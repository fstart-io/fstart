//! Platform-level ACPI table assembly.
//!
//! The generic assembler ([`assemble`] / [`assemble_and_write`])
//! combines platform tables, per-device DSDT AML, and extra tables
//! into a complete, contiguous ACPI table set.  It is
//! architecture-neutral — RSDP, XSDT, DSDT, and FADT are the same
//! on ARM and x86.
//!
//! Architecture-specific modules provide the platform tables:
//!
//! - [`arm`] — MADT (GICv3), GTDT, ARM FADT flags.  Gated behind
//!   the `arm` feature.

extern crate alloc;

#[cfg(feature = "arm")]
pub mod arm;

#[cfg(feature = "x86")]
pub mod x86;

use alloc::vec;
use alloc::vec::Vec;

use acpi_tables::Aml;
use acpi_tables::facs::FACS;
use acpi_tables::fadt::{FADT, FADTBuilder, Flags, PmProfile};
use acpi_tables::rsdp::Rsdp;
use acpi_tables::xsdt::XSDT;

use crate::{copy_at, serialize};

/// Size of a standard ACPI SDT header (signature + length + revision +
/// checksum + OEMID + OEM table ID + OEM revision + creator ID + creator
/// revision).
const ACPI_SDT_HEADER_SIZE: usize = 36;

/// Size of each XSDT entry (64-bit physical address pointer).
const XSDT_ENTRY_SIZE: usize = 8;

// Re-export ARM types when available, for convenience.
#[cfg(feature = "arm")]
pub use arm::{ArmConfig, IortConfig, WatchdogConfig};

// Re-export x86 types when available.
#[cfg(feature = "x86")]
pub use x86::{HpetConfig, IoApicConfig, IsoConfig, X86Config, X86Fadt, X86PlatformProvider};

/// Platform-specific ACPI configuration enum.
///
/// Each variant carries the parameters for platform-level tables.
pub enum PlatformConfig {
    /// ARM platform (GICv3, generic timers, HW-reduced ACPI + PSCI).
    #[cfg(feature = "arm")]
    Arm(ArmConfig),

    /// x86 platform (Local APIC + I/O APIC, optional HPET).
    #[cfg(feature = "x86")]
    X86(X86Config),
}

/// Platform ACPI reset register description for the FADT `RESET_REG` / `RESET_VALUE` fields.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResetReg {
    /// 8-bit System I/O port reset register.
    Io { port: u16, value: u8 },
    /// 8-bit System Memory (MMIO) reset register.
    Mmio { address: u64, value: u8 },
}

impl ResetReg {
    /// Standard PC/AT chipset reset via I/O port `0x0CF9` with value `0x06`.
    pub const CF9: Self = Self::Io {
        port: 0x0cf9,
        value: 0x06,
    };

    /// Value written to trigger the reset.
    pub const fn value(self) -> u8 {
        match self {
            Self::Io { value, .. } | Self::Mmio { value, .. } => value,
        }
    }

    /// ACPI Generic Address Structure for this reset register.
    pub fn gas(self) -> acpi_tables::gas::GAS {
        use acpi_tables::gas::{AccessSize, AddressSpace, GAS};
        match self {
            Self::Io { port, .. } => GAS::new(
                AddressSpace::SystemIo,
                8,
                0,
                AccessSize::ByteAccess,
                port.into(),
            ),
            Self::Mmio { address, .. } => GAS::new(
                AddressSpace::SystemMemory,
                8,
                0,
                AccessSize::ByteAccess,
                address,
            ),
        }
    }
}

/// FADT configuration — architecture-neutral parameters that control
/// which FADT flags and fields are set.
///
/// Platform modules populate this; the generic assembler uses it to
/// build the FADT.
pub struct FadtConfig {
    /// Set the HW-Reduced ACPI flag (no legacy hardware).
    pub hw_reduced: bool,
    /// Set the Low Power S0 Idle Capable flag.
    pub low_power_s0: bool,
    /// Set ARM PSCI compliant boot arch flag.
    pub arm_psci: bool,
    /// ACPI PM profile.
    pub pm_profile: PmProfile,
    /// PM1a Event Block I/O port base (x86 only, 0 = unused).
    pub pm1a_evt_blk: u32,
    /// Use 16-bit accesses to the two halves of the 32-bit event block.
    pub pm1_evt_word_access: bool,
    /// PM1a Control Block I/O port base.
    pub pm1a_cnt_blk: u32,
    /// PM Timer Block I/O port base.
    pub pm_tmr_blk: u32,
    /// GPE0 Block I/O port base.
    pub gpe0_blk: u32,
    /// Total GPE0 status-plus-enable block length in bytes.
    pub gpe0_blk_len: u8,
    /// Use byte accesses for `X_GPE0_BLK` (wrapping `bit_width` for 32-byte blocks).
    pub gpe0_byte_access: bool,
    /// SCI interrupt number.
    pub sci_int: u16,
    /// IAPC boot arch flags (8042, legacy devices, etc.).
    pub iapc_boot_arch: u16,
    /// Optional SMI command port used by OSPM to switch ACPI mode.
    pub smi_cmd: u32,
    /// Value written to `smi_cmd` to enable ACPI mode.
    pub acpi_enable: u8,
    /// Value written to `smi_cmd` to disable ACPI mode.
    pub acpi_disable: u8,
    /// ACPI reset register (I/O port or MMIO) when the platform has one.
    pub reset_reg: Option<ResetReg>,
    /// Legacy x86 FADT feature flags (`RESET_REG_SUP` comes from `reset_reg`).
    pub x86_flags: u32,
    /// C2/C3 worst-case latencies (x86).
    pub p_lvl2_lat: u16,
    pub p_lvl3_lat: u16,
    /// Duty cycle field offset in P_CNT (x86).
    pub duty_offset: u8,
    /// P_CNT throttling duty-cycle field width (x86); zero when unsupported.
    pub duty_width: u8,
    /// One-byte PM2 control block I/O port; zero when absent.
    pub pm2_cnt_blk: u32,
}

impl Default for FadtConfig {
    fn default() -> Self {
        Self {
            hw_reduced: false,
            low_power_s0: false,
            arm_psci: false,
            pm_profile: PmProfile::Unspecified,
            pm1a_evt_blk: 0,
            pm1_evt_word_access: false,
            pm1a_cnt_blk: 0,
            pm_tmr_blk: 0,
            gpe0_blk: 0,
            gpe0_blk_len: 0,
            gpe0_byte_access: false,
            sci_int: 0,
            iapc_boot_arch: 0,
            smi_cmd: 0,
            acpi_enable: 0,
            acpi_disable: 0,
            reset_reg: None,
            // The ICH7 (i82801gx) FADT. TMR_VAL_EXT stays clear: the ICH
            // PM timer is 24 bits wide.
            x86_flags: Flags::Wbinvd as u32
                | Flags::ProcC1 as u32
                | Flags::PLvl2Up as u32
                | Flags::SlpButton as u32
                | Flags::RtcS4 as u32
                | Flags::UsePlatformClock as u32,
            p_lvl2_lat: 1,
            p_lvl3_lat: 85,
            duty_offset: 1,
            duty_width: 0,
            pm2_cnt_blk: 0,
        }
    }
}

/// Assemble a complete ACPI table set and write it to physical memory.
///
/// Returns the total size in bytes of the written table data.
///
/// # Arguments
///
/// * `table_addr` — Physical address in DRAM for the table placement.
/// * `platform` — Platform-level config (determines MADT, GTDT, FADT).
/// * `device_dsdt_aml` — Concatenated AML bytes from all devices
///   (via `AcpiDevice::dsdt_aml()`), to be placed inside `\_SB` scope.
/// * `device_extra_tables` — Pre-serialized standalone tables from
///   devices (SPCR, MCFG). Each `Vec<u8>` is a complete ACPI table.
pub fn assemble_and_write(
    table_addr: u64,
    platform: &PlatformConfig,
    device_dsdt_aml: &[u8],
    device_extra_tables: &[Vec<u8>],
) -> usize {
    let (data, _) =
        assemble_for_platform(table_addr, platform, device_dsdt_aml, device_extra_tables);
    let len = data.len();
    // SAFETY: the caller supplies a sufficiently large writable physical region.
    unsafe {
        core::ptr::copy_nonoverlapping(data.as_ptr(), table_addr as *mut u8, len);
    }
    len
}

/// Placement of the assembled table set, relative to its RSDP.
#[derive(Debug, PartialEq, Eq)]
pub struct TableLayout {
    /// Total bytes occupied, including alignment padding.
    pub len: usize,
    /// Byte offset for each supplied extra table, in input order.
    pub extra_offsets: Vec<usize>,
}

/// Assemble into bounded caller-owned storage. No bytes are copied until the
/// complete table set fits; callers publish RSDP only after this succeeds.
pub fn assemble_into(
    bytes: &mut [u8],
    table_addr: u64,
    platform: &PlatformConfig,
    device_dsdt_aml: &[u8],
    device_extra_tables: &[Vec<u8>],
) -> Result<TableLayout, crate::AmlError> {
    table_addr
        .checked_add(u64::try_from(bytes.len()).map_err(|_| crate::AmlError::LengthOverflow)?)
        .ok_or(crate::AmlError::LengthOverflow)?;
    let (data, extra_offsets) =
        assemble_for_platform(table_addr, platform, device_dsdt_aml, device_extra_tables);
    let out = bytes
        .get_mut(..data.len())
        .ok_or(crate::AmlError::Capacity)?;
    out.copy_from_slice(&data);
    Ok(TableLayout {
        len: data.len(),
        extra_offsets,
    })
}

fn assemble_for_platform(
    table_addr: u64,
    platform: &PlatformConfig,
    device_dsdt_aml: &[u8],
    device_extra_tables: &[Vec<u8>],
) -> (Vec<u8>, Vec<usize>) {
    // Delegate to the platform module to build platform-specific
    // tables (MADT, GTDT/HPET) and FADT configuration.
    let (platform_tables, fadt_config) = match platform {
        #[cfg(feature = "arm")]
        PlatformConfig::Arm(cfg) => arm::build_platform_tables(cfg),
        #[cfg(feature = "x86")]
        PlatformConfig::X86(cfg) => x86::build_platform_tables(cfg),
    };

    assemble_with_offsets(
        table_addr,
        &fadt_config,
        &platform_tables,
        device_dsdt_aml,
        device_extra_tables,
    )
}

/// Assemble a complete ACPI table set into a contiguous buffer.
///
/// This is the generic, architecture-neutral assembler.  It takes
/// pre-built platform tables and FADT config from the platform module,
/// combines them with per-device DSDT AML and extra tables, and
/// produces a contiguous buffer starting with RSDP.
///
/// Table order: RSDP, XSDT, DSDT, FADT, FACS (x86), [platform tables...],
/// [extra tables...]
///
/// Returns a `Vec<u8>` ready to be copied to `base_addr` in DRAM.
pub fn assemble(
    base_addr: u64,
    fadt_config: &FadtConfig,
    platform_tables: &[Vec<u8>],
    device_dsdt_aml: &[u8],
    device_extra_tables: &[Vec<u8>],
) -> Vec<u8> {
    assemble_with_offsets(
        base_addr,
        fadt_config,
        platform_tables,
        device_dsdt_aml,
        device_extra_tables,
    )
    .0
}

fn assemble_with_offsets(
    base_addr: u64,
    fadt_config: &FadtConfig,
    platform_tables: &[Vec<u8>],
    device_dsdt_aml: &[u8],
    device_extra_tables: &[Vec<u8>],
) -> (Vec<u8>, Vec<usize>) {
    // Build DSDT: header + device AML inside \_SB scope.
    let dsdt_bytes = build_dsdt(device_dsdt_aml);

    // Phase 1: Calculate layout with 16-byte alignment.
    // XSDT entries: FADT + each platform table + each extra table
    let num_xsdt_entries = 1 + platform_tables.len() + device_extra_tables.len();
    let rsdp_size = Rsdp::len();
    let xsdt_estimate = ACPI_SDT_HEADER_SIZE + XSDT_ENTRY_SIZE * num_xsdt_entries;
    let fadt_size = FADT::len();
    let facs_size = if fadt_config.pm1a_evt_blk != 0 {
        FACS::len()
    } else {
        0
    };

    let mut offset: usize = 0;

    let rsdp_off = offset;
    offset += rsdp_size.next_multiple_of(16);

    let xsdt_off = offset;
    offset += xsdt_estimate.next_multiple_of(16);

    let dsdt_off = offset;
    offset += dsdt_bytes.len().next_multiple_of(16);

    let fadt_off = offset;
    offset += fadt_size.next_multiple_of(16);

    // FACS requires absolute 64-byte alignment, unlike ordinary SDTs.
    if facs_size != 0 {
        offset += ((64 - ((base_addr + offset as u64) & 63)) & 63) as usize;
    }
    let facs_off = offset;
    offset += facs_size.next_multiple_of(64);

    // Platform tables (MADT, GTDT, etc.)
    let mut platform_offsets = Vec::new();
    for pt in platform_tables {
        platform_offsets.push(offset);
        offset += pt.len().next_multiple_of(16);
    }

    // Device extra tables (SPCR, MCFG, etc.)
    let mut extra_offsets = Vec::new();
    for et in device_extra_tables {
        extra_offsets.push(offset);
        offset += et.len().next_multiple_of(16);
    }

    let total_size = offset;

    // Phase 2: Build cross-referencing tables.
    let dsdt_addr = base_addr + dsdt_off as u64;
    let fadt_addr = base_addr + fadt_off as u64;
    let facs_addr = if facs_size != 0 {
        base_addr + facs_off as u64
    } else {
        0
    };
    let xsdt_addr = base_addr + xsdt_off as u64;

    // Build FADT with DSDT and optional FACS references.
    let fadt_bytes = build_fadt(dsdt_addr, facs_addr, fadt_config);
    let facs_bytes = if facs_size != 0 {
        Some(serialize(&FACS::new()))
    } else {
        None
    };

    // Build XSDT referencing FADT + platform tables + extra tables.
    let mut xsdt = XSDT::new(crate::OEM_ID, crate::OEM_TABLE_ID, crate::OEM_REVISION);
    xsdt.add_entry(fadt_addr);
    for (i, _) in platform_tables.iter().enumerate() {
        xsdt.add_entry(base_addr + platform_offsets[i] as u64);
    }
    for (i, _) in device_extra_tables.iter().enumerate() {
        xsdt.add_entry(base_addr + extra_offsets[i] as u64);
    }
    let xsdt_bytes = serialize(&xsdt);
    assert!(
        xsdt_bytes.len() <= xsdt_estimate,
        "XSDT serialized size ({}) exceeds estimate ({})",
        xsdt_bytes.len(),
        xsdt_estimate,
    );

    // Build RSDP pointing to XSDT.
    let rsdp = Rsdp::new(crate::OEM_ID, xsdt_addr);
    let rsdp_bytes = serialize(&rsdp);

    // Phase 3: Assemble into contiguous buffer.
    let mut buffer = vec![0u8; total_size];

    copy_at(&mut buffer, rsdp_off, &rsdp_bytes);
    copy_at(&mut buffer, xsdt_off, &xsdt_bytes);
    copy_at(&mut buffer, dsdt_off, &dsdt_bytes);
    copy_at(&mut buffer, fadt_off, &fadt_bytes);
    if let Some(facs) = facs_bytes.as_ref() {
        copy_at(&mut buffer, facs_off, facs);
    }
    for (i, pt) in platform_tables.iter().enumerate() {
        copy_at(&mut buffer, platform_offsets[i], pt);
    }
    for (i, et) in device_extra_tables.iter().enumerate() {
        copy_at(&mut buffer, extra_offsets[i], et);
    }

    (buffer, extra_offsets)
}

/// Build the FADT from architecture-neutral configuration.
/// Coreboot's PC-compatible date-alarm index. Register D advertises that the
/// optional day-of-month alarm is not a normal time register.
const RTC_DAY_ALRM: u8 = 0x0d;
/// This mc146818-compatible RTC has no month-alarm register.
const RTC_MON_ALRM: u8 = 0;
fn build_fadt(dsdt_addr: u64, facs_addr: u64, config: &FadtConfig) -> Vec<u8> {
    // ARM platform has its own build_fadt that handles arm_boot_arch.
    #[cfg(feature = "arm")]
    if config.arm_psci {
        return arm::build_fadt(dsdt_addr, config);
    }

    // x86-style FADT with PM block addresses.
    //
    // If PM block addresses are set (non-zero), we build a full FADT
    // with legacy PM register pointers (pm1a_evt_blk, pm1a_cnt_blk,
    // pm_tmr_blk, gpe0_blk). Otherwise fall back to the builder for
    // HW-reduced platforms.
    if config.pm1a_evt_blk != 0 {
        return build_x86_fadt(dsdt_addr, facs_addr, config);
    }

    // HW-reduced path (no PM registers).
    let mut fadt_builder =
        FADTBuilder::new(crate::OEM_ID, crate::OEM_TABLE_ID, crate::OEM_REVISION)
            .dsdt_64(dsdt_addr)
            .preferred_pm_profile(config.pm_profile);

    if config.hw_reduced {
        fadt_builder = fadt_builder.flag(Flags::HwReducedAcpi);
    }
    if config.low_power_s0 {
        fadt_builder = fadt_builder.flag(Flags::LowPowerS0IdleCapable);
    }
    if let Some(reset) = config.reset_reg {
        fadt_builder.reset_reg = reset.gas();
        fadt_builder.reset_value = reset.value();
        fadt_builder = fadt_builder.flag(Flags::ResetRegSup);
    }

    let fadt = fadt_builder.finalize();
    let mut bytes = Vec::new();
    fadt.to_aml_bytes(&mut bytes);
    bytes
}

/// Build an x86 FADT with full PM block addresses.
///
/// Uses `acpi_tables::fadt::FADTBuilder` with typed struct fields
/// instead of raw byte-offset writes. Matches coreboot's `acpi_fill_fadt`
/// for ICH7: PM1a event/control blocks, PM timer, GPE0, SCI interrupt,
/// IAPC boot arch flags, and the standard ACPI flags.
fn build_x86_fadt(dsdt_addr: u64, facs_addr: u64, config: &FadtConfig) -> Vec<u8> {
    use acpi_tables::Aml;
    use acpi_tables::fadt::{FADTBuilder, Flags};
    use acpi_tables::gas::{AccessSize, AddressSpace, GAS};

    /// Helper: build a GAS for a System I/O port.
    fn gas_io(port: u32, bit_width: u8) -> GAS {
        GAS::new(
            AddressSpace::SystemIo,
            bit_width,
            0,
            if bit_width <= 8 {
                AccessSize::ByteAccess
            } else if bit_width <= 16 {
                AccessSize::WordAccess
            } else if bit_width <= 32 {
                AccessSize::DwordAccess
            } else {
                AccessSize::QwordAccess
            },
            port as u64,
        )
    }

    let mut b = FADTBuilder::new(crate::OEM_ID, crate::OEM_TABLE_ID, crate::OEM_REVISION);

    // DSDT and FACS pointers (64-bit).
    b = b.dsdt_64(dsdt_addr).firmware_ctrl_64(facs_addr);

    // PM profile.
    b = b.preferred_pm_profile(config.pm_profile);

    // SCI interrupt and optional ACPI mode switching.  Only platforms with
    // a real SMI handler should advertise SMI_CMD/ACPI_ENABLE here.
    b.sci_int = (config.sci_int).into();
    b.smi_cmd = config.smi_cmd.into();
    b.acpi_enable = config.acpi_enable;
    b.acpi_disable = config.acpi_disable;

    // Legacy PM block addresses (32-bit I/O port).
    b.pm1a_evt_blk = config.pm1a_evt_blk.into();
    b.pm1a_cnt_blk = config.pm1a_cnt_blk.into();
    b.pm_tmr_blk = config.pm_tmr_blk.into();
    b.gpe0_blk = config.gpe0_blk.into();

    // PM block lengths.
    b.pm1_evt_len = 4;
    b.pm1_cnt_len = 2;
    b.pm_tmr_len = 4;
    b.gpe0_blk_len = config.gpe0_blk_len;
    if config.pm2_cnt_blk != 0 {
        b.pm2_cnt_blk = config.pm2_cnt_blk.into();
        b.pm2_cnt_len = 1;
    }

    // C-state latencies.
    b.p_lvl2_lat = config.p_lvl2_lat.into();
    b.p_lvl3_lat = config.p_lvl3_lat.into();

    // Duty cycle.
    b.duty_offset = config.duty_offset;
    b.duty_width = config.duty_width;

    // RTC alarm register offsets (mc146818 on every PC-compatible platform).
    // The century register is deliberately not advertised: this chipset does
    // not take firmware writes to it (Linux read a bogus century and dated the
    // system to the year 16126), and its year heuristic already resolves the
    // two-digit year the RTC stores.
    b.day_alrm = RTC_DAY_ALRM;
    b.mon_alrm = RTC_MON_ALRM;

    // IAPC boot architecture flags.
    b.iapc_boot_arch = config.iapc_boot_arch.into();

    let masked_flags =
        config.x86_flags & !(Flags::LowPowerS0IdleCapable as u32 | Flags::ResetRegSup as u32);
    b.flags = masked_flags.into();
    if config.low_power_s0 {
        b = b.flag(Flags::LowPowerS0IdleCapable);
    }

    // Platform reset register, when the chipset implements one.
    if let Some(reset) = config.reset_reg {
        b.reset_reg = reset.gas();
        b.reset_value = reset.value();
        b = b.flag(Flags::ResetRegSup);
    }

    // Extended PM block addresses (GAS).
    b.x_pm1a_evt_blk = if config.pm1_evt_word_access {
        GAS::new(
            AddressSpace::SystemIo,
            32,
            0,
            AccessSize::WordAccess,
            u64::from(config.pm1a_evt_blk),
        )
    } else {
        gas_io(config.pm1a_evt_blk, 32)
    };
    b.x_pm1a_cnt_blk = gas_io(config.pm1a_cnt_blk, 16);
    b.x_pm_tmr_blk = gas_io(config.pm_tmr_blk, 32);
    if config.pm2_cnt_blk != 0 {
        b.x_pm2_cnt_blk = gas_io(config.pm2_cnt_blk, 8);
    }
    b.x_gpe0_blk = if config.gpe0_byte_access {
        // A 32-byte block (Lynx Point-LP) cannot express 256 bits in the GAS
        // width byte: use zero and retain the authoritative GPE0_BLK_LEN.
        GAS::new(
            AddressSpace::SystemIo,
            config.gpe0_blk_len.wrapping_mul(8),
            0,
            AccessSize::ByteAccess,
            u64::from(config.gpe0_blk),
        )
    } else {
        gas_io(config.gpe0_blk, config.gpe0_blk_len.saturating_mul(8))
    };

    let fadt = b.finalize();
    let mut bytes = Vec::new();
    fadt.to_aml_bytes(&mut bytes);
    bytes
}

/// Build the DSDT from collected device AML bytes with the AML linker.
pub fn build_dsdt(device_aml: &[u8]) -> Vec<u8> {
    let mut bytes = vec![0; 48 + device_aml.len()];
    let len = {
        let writer = crate::aml_linker::AmlWriter::table(
            &mut bytes,
            *b"DSDT",
            2,
            crate::OEM_ID,
            crate::OEM_TABLE_ID,
            crate::OEM_REVISION,
            |writer| {
                if !device_aml.is_empty() {
                    writer.scope("\\_SB_", |writer| writer.raw(device_aml))?;
                }
                Ok(())
            },
        )
        .expect("DSDT construction failed");
        writer.position()
    };
    bytes.truncate(len);
    bytes
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn x86_fadt_advertises_only_the_supported_rtc_date_alarm() {
        let config = FadtConfig {
            pm1a_evt_blk: 0x500,
            gpe0_blk_len: 8,
            ..Default::default()
        };
        let bytes = build_x86_fadt(0x1000, 0x2000, &config);
        assert_eq!(bytes[core::mem::offset_of!(FADTBuilder, day_alrm)], 0x0d);
        assert_eq!(bytes[core::mem::offset_of!(FADTBuilder, mon_alrm)], 0);
    }

    #[test]
    fn x86_fadt_carries_chipset_pm_policy_and_a_24_bit_timer() {
        let config = FadtConfig {
            pm2_cnt_blk: 0x550,
            p_lvl3_lat: 0x39,
            duty_width: 3,
            x86_flags: FadtConfig::default().x86_flags | Flags::DckCap as u32,
            ..Default::default()
        };
        let bytes = build_x86_fadt(0x1000, 0x2000, &config);
        let at = |offset| bytes[offset];
        let word = |offset| u16::from_le_bytes([bytes[offset], bytes[offset + 1]]);
        let dword =
            |offset: usize| u32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap());
        assert_eq!(
            dword(core::mem::offset_of!(FADTBuilder, pm2_cnt_blk)),
            0x550
        );
        assert_eq!(at(core::mem::offset_of!(FADTBuilder, pm2_cnt_len)), 1);
        assert_eq!(word(core::mem::offset_of!(FADTBuilder, p_lvl3_lat)), 0x39);
        assert_eq!(at(core::mem::offset_of!(FADTBuilder, duty_offset)), 1);
        assert_eq!(at(core::mem::offset_of!(FADTBuilder, duty_width)), 3);
        let flags = dword(core::mem::offset_of!(FADTBuilder, flags));
        assert_eq!(flags & Flags::TmrValExt as u32, 0);
        assert_ne!(flags & Flags::DckCap as u32, 0);
    }

    #[test]
    fn test_assemble_generic() {
        // Build with no platform tables and no devices — just RSDP + XSDT + DSDT + FADT.
        let fadt_config = FadtConfig {
            hw_reduced: true,
            low_power_s0: false,
            arm_psci: false,
            pm_profile: PmProfile::Unspecified,
            ..Default::default()
        };

        let data = assemble(0x1000_0000, &fadt_config, &[], &[], &[]);

        // Verify RSDP signature at offset 0.
        assert_eq!(&data[0..8], b"RSD PTR ");

        // Verify RSDP checksum (first 20 bytes).
        let sum = data[..20].iter().fold(0u8, |a, &x| a.wrapping_add(x));
        assert_eq!(sum, 0, "RSDP checksum failed");

        // Should have RSDP + XSDT + DSDT + FADT at minimum.
        assert!(data.len() > 100, "assembled tables too small");

        // DSDT should be present (search for signature).
        assert!(
            data.windows(4).any(|w| w == b"DSDT"),
            "DSDT not found in assembled data"
        );

        // FADT should be present.
        assert!(
            data.windows(4).any(|w| w == b"FACP"),
            "FADT not found in assembled data"
        );
    }

    #[test]
    fn test_assemble_with_platform_and_extra_tables() {
        let fadt_config = FadtConfig {
            hw_reduced: true,
            low_power_s0: true,
            arm_psci: false,
            pm_profile: PmProfile::PerformanceServer,
            ..Default::default()
        };

        // Fake platform table (just needs to be a valid ACPI table-shaped blob).
        let mut fake_platform = vec![0u8; 44]; // minimal ACPI table header
        fake_platform[0..4].copy_from_slice(b"TEST");
        fake_platform[4..8].copy_from_slice(&44u32.to_le_bytes());

        // Fake extra table.
        let mut fake_extra = vec![0u8; 44];
        fake_extra[0..4].copy_from_slice(b"XTRA");
        fake_extra[4..8].copy_from_slice(&44u32.to_le_bytes());

        let data = assemble(
            0x1000_0000,
            &fadt_config,
            &[fake_platform],
            &[],
            &[fake_extra],
        );

        // All four table signatures should be present.
        for sig in [b"DSDT", b"FACP", b"TEST", b"XTRA"] {
            assert!(
                data.windows(4).any(|w| w == sig),
                "{} not found",
                core::str::from_utf8(sig).unwrap()
            );
        }
    }

    #[test]
    fn test_pkg_length_encoding() {
        // 1-byte
        assert_eq!(crate::encode_pkg_length(10), vec![11]);
        // 2-byte boundary
        let pkg = crate::encode_pkg_length(100);
        assert_eq!(pkg.len(), 2);
        assert!(pkg[0] & 0x40 != 0);
    }

    #[cfg(feature = "arm")]
    #[test]
    fn test_assemble_arm_platform() {
        let arm_cfg = ArmConfig {
            num_cpus: 1,
            gic_dist_base: 0x4006_0000,
            gic_redist_base: 0x4008_0000,
            gic_redist_length: None,
            gic_its_base: Some(0x4408_1000),
            timer_gsivs: (29, 30, 27, 26),
            watchdog: Some(WatchdogConfig {
                refresh_base: 0x5001_0000,
                control_base: 0x5001_1000,
                gsiv: 48,
            }),
            iort: None,
        };

        let (platform_tables, fadt_config) = arm::build_platform_tables(&arm_cfg);
        let data = assemble(0x1000_0000, &fadt_config, &platform_tables, &[], &[]);

        assert_eq!(&data[0..8], b"RSD PTR ");
        // Should contain MADT, GTDT, FADT, DSDT.
        for sig in [b"APIC", b"GTDT", b"FACP", b"DSDT"] {
            assert!(
                data.windows(4).any(|w| w == sig),
                "{} not found",
                core::str::from_utf8(sig).unwrap()
            );
        }
    }

    #[test]
    fn test_pkg_length_boundaries() {
        // 1-byte max: content_len + 1 = 0x3F (63), content = 62
        let pkg = crate::encode_pkg_length(62);
        assert_eq!(pkg.len(), 1);
        assert_eq!(pkg[0], 63);

        // 1-byte max edge: content_len + 1 = 0x3F
        let pkg = crate::encode_pkg_length(62);
        assert_eq!(pkg.len(), 1);

        // Transition to 2-byte: content_len + 1 = 0x40 (doesn't fit 6 bits)
        let pkg = crate::encode_pkg_length(63);
        assert_eq!(pkg.len(), 2);
        // Verify total encodes to 63 + 2 = 65
        let total = (pkg[0] as usize & 0x0F) | ((pkg[1] as usize) << 4);
        assert_eq!(total, 65);

        // 2-byte max: content_len + 2 = 0xFFF (4095), content = 4093
        let pkg = crate::encode_pkg_length(4093);
        assert_eq!(pkg.len(), 2);

        // Transition to 3-byte: content_len + 2 = 0x1000
        let pkg = crate::encode_pkg_length(4094);
        assert_eq!(pkg.len(), 3);
    }

    #[test]
    fn x86_fadt_word_pm1_and_byte_gpe0_access() {
        let config = FadtConfig {
            pm1a_evt_blk: 0x1800,
            pm1_evt_word_access: true,
            gpe0_blk: 0x1880,
            gpe0_blk_len: 32,
            gpe0_byte_access: true,
            ..Default::default()
        };
        let bytes = build_x86_fadt(0x1000, 0x2000, &config);
        let pm1 = core::mem::offset_of!(FADTBuilder, x_pm1a_evt_blk);
        // SystemIo(1), bit_width=32, bit_offset=0, WordAccess(2)
        assert_eq!(&bytes[pm1..pm1 + 4], &[1, 32, 0, 2]);
        let gpe0 = core::mem::offset_of!(FADTBuilder, x_gpe0_blk);
        // SystemIo(1), bit_width=0 (32*8 wraps), bit_offset=0, ByteAccess(1)
        assert_eq!(&bytes[gpe0..gpe0 + 4], &[1, 0, 0, 1]);
        assert_eq!(bytes[core::mem::offset_of!(FADTBuilder, gpe0_blk_len)], 32);
    }
}
