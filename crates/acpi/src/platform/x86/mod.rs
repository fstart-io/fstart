//! x86 platform ACPI table builders (MADT, optional HPET, FADT config).

extern crate alloc;

use alloc::vec::Vec;

use fstart_core::acpi::AcpiSmiConfig;

use super::FadtConfig;
pub use super::ResetReg;

pub mod wake;

/// BIOS Data Area pointer to the EBDA segment (physical `0x040E`).
pub const BDA_EBDA_SEG_PTR: u64 = 0x040e;
/// Conventional x86 EBDA base address (636 KiB).
pub const EBDA_BASE: usize = 0x0009_f000;
/// Conventional x86 EBDA size (4 KiB).
pub const EBDA_SIZE: usize = 0x1000;

/// Standard x86 Local APIC MMIO base address.
pub const PC_LAPIC_BASE: u64 = fstart_arch::x86::lapic::DEFAULT_BASE as u64;
/// Standard x86 I/O APIC MMIO base address.
const PC_IOAPIC_BASE: u64 = 0xFEC0_0000;
/// Standard x86 HPET MMIO base address.
pub const PC_HPET_BASE: u64 = 0xFED0_0000;
/// Standard PC ACPI System Control Interrupt (ISA IRQ 9).
pub const PC_SCI_IRQ: u8 = 9;

/// Valid MADT MPS INTI polarity and trigger flag combinations.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IsoFlags(u16);

impl IsoFlags {
    /// Conforms to bus specifications.
    pub const CONFORMING: Self = Self(0x0000);
    /// Edge-triggered, active-high.
    pub const EDGE_HIGH: Self = Self(0x0005);
    /// Level-triggered, active-high.
    pub const LEVEL_HIGH: Self = Self(0x000D);
    /// Level-triggered, active-low.
    pub const LEVEL_LOW: Self = Self(0x000F);

    pub const fn raw(self) -> u16 {
        self.0
    }
}

/// x86 platform configuration for ACPI table generation.
///
/// Describes the APIC interrupt controllers, optional HPET, the legacy ACPI
/// fixed hardware and the FADT feature set of an x86 platform.
pub struct X86Config {
    /// Local APIC IDs in MADT order; the ACPI processor UID is the index.
    pub apic_ids: Vec<u32>,
    /// Local APIC base address (usually 0xFEE0_0000).
    pub lapic_base: u64,
    /// MADT Local APIC NMI for all processors on this LINT pin.
    pub lapic_nmi_lint: Option<u8>,
    /// I/O APIC entries.
    pub ioapics: Vec<IoApicConfig>,
    /// Interrupt Source Override entries (ISA IRQ remapping).
    pub isos: Vec<IsoConfig>,
    /// HPET table (optional; `None` leaves the PM Timer only).
    pub hpet: Option<HpetConfig>,
    /// Whether dual 8259 PICs are present (MADT `PCAT_COMPAT`).
    pub legacy_devices: bool,
    /// SCI interrupt number (System Control Interrupt for ACPI events).
    pub sci_irq: u8,
    /// PMBASE I/O port base (chipset-specific, e.g. 0x500 for ICH7).
    ///
    /// Used to derive PM1a_EVT_BLK, PM1a_CNT_BLK, and PM_TMR_BLK addresses
    /// in the FADT.
    pub pmbase: u16,
    /// Offset of the chipset's GPE0 status block from PMBASE.
    pub gpe0_offset: u16,
    /// Total GPE0 status-plus-enable block length in bytes.
    pub gpe0_length: u8,
    /// Optional SMI command port and ACPI enable/disable values.
    ///
    /// Leave as `None` unless the platform has installed an SMI handler
    /// that handles those commands.
    pub acpi_smi: Option<AcpiSmiConfig>,
    /// FADT boot architecture, feature flags and processor power fields.
    pub fadt: X86Fadt,
}

/// The chipset-specific FADT fields of a legacy (non HW-reduced) x86 platform.
#[derive(Debug, Clone, Copy)]
pub struct X86Fadt {
    pub pm_profile: acpi_tables::fadt::PmProfile,
    /// IAPC_BOOT_ARCH: bit 0 legacy devices, bit 1 8042.
    pub iapc_boot_arch: u16,
    /// FADT feature flags, without `RESET_REG_SUP` (set from the reset
    /// register).
    pub flags: u32,
    pub p_lvl2_lat: u16,
    pub p_lvl3_lat: u16,
    pub duty_offset: u8,
    /// Width of the P_CNT throttling duty field; zero without throttling.
    pub duty_width: u8,
    /// One-byte PM2 control block (`ARB_DIS`) at this PMBASE offset.
    pub pm2_cnt_offset: Option<u16>,
    /// Use 16-bit accesses for the two halves of the 32-bit PM1a event block.
    pub pm1_evt_word_access: bool,
    /// Use byte accesses for `X_GPE0_BLK` (required for 32-byte blocks such as
    /// Lynx Point-LP, where 256 bits wraps the GAS `bit_width` byte to zero).
    pub gpe0_byte_access: bool,
    /// Set the FADT `LOW_POWER_S0_IDLE_CAPABLE` flag (S0ix / Modern Standby).
    pub low_power_s0: bool,
    /// Platform reset register (`RESET_REG` / `RESET_VALUE`); `None` leaves
    /// `RESET_REG_SUP` clear.
    pub reset_reg: Option<ResetReg>,
}

impl Default for X86Fadt {
    /// The ICH7 (i82801gx) values, legacy devices and 8042.
    fn default() -> Self {
        let defaults = FadtConfig::default();
        Self {
            pm_profile: acpi_tables::fadt::PmProfile::Desktop,
            iapc_boot_arch: IAPC_LEGACY_DEVICES | IAPC_8042,
            flags: defaults.x86_flags,
            p_lvl2_lat: defaults.p_lvl2_lat,
            p_lvl3_lat: defaults.p_lvl3_lat,
            duty_offset: defaults.duty_offset,
            duty_width: defaults.duty_width,
            pm2_cnt_offset: None,
            pm1_evt_word_access: false,
            gpe0_byte_access: false,
            low_power_s0: false,
            reset_reg: Some(ResetReg::CF9),
        }
    }
}

/// IAPC_BOOT_ARCH: LPC/ISA legacy devices are present.
pub const IAPC_LEGACY_DEVICES: u16 = 1 << 0;
/// IAPC_BOOT_ARCH: an 8042 keyboard controller is present.
pub const IAPC_8042: u16 = 1 << 1;

/// Runtime provider for chipset/platform-owned x86 ACPI topology.
///
/// Board metadata selects that x86 ACPI tables are needed; the southbridge or
/// platform driver supplies APIC, HPET, PMBASE, and SCI details from the
/// hardware model it initializes.
pub trait X86PlatformProvider {
    /// Build the x86 platform ACPI configuration using the runtime CPU count
    /// discovered by MP init.
    fn x86_platform_config(&self, online_cpus: u32) -> X86Config;
}

#[derive(Debug, Clone, Copy)]
pub struct IoApicConfig {
    pub id: u8,
    pub base: u64,
    pub gsi_base: u32,
}

impl IoApicConfig {
    /// Standard single PC I/O APIC at [`PC_IOAPIC_BASE`] serving GSI 0+.
    pub const fn pc(id: u8) -> Self {
        Self {
            id,
            base: PC_IOAPIC_BASE,
            gsi_base: 0,
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct IsoConfig {
    /// Bus source (0 = ISA).
    pub bus: u8,
    pub source: u8,
    pub gsi: u32,
    /// MADT MPS INTI flags.
    pub flags: u16,
}

/// Standard PC MADT interrupt source overrides: ISA IRQ 0 -> GSI 2 and, when
/// `sci_irq < 16`, the ISA SCI override.
pub fn pc_isos(sci_irq: u8, timer_flags: IsoFlags, sci_flags: IsoFlags) -> Vec<IsoConfig> {
    let mut isos = Vec::with_capacity(2);
    isos.push(IsoConfig {
        bus: 0,
        source: 0,
        gsi: 2,
        flags: timer_flags.raw(),
    });
    if sci_irq < 16 {
        isos.push(IsoConfig {
            bus: 0,
            source: sci_irq,
            gsi: u32::from(sci_irq),
            flags: sci_flags.raw(),
        });
    }
    isos
}

#[derive(Debug, Clone, Copy)]
pub struct HpetConfig {
    pub base: u64,
    pub timer_block_id: u32,
    /// Minimum clock tick in femtoseconds.
    pub min_tick: u16,
}

pub fn build_platform_tables(config: &X86Config) -> (Vec<Vec<u8>>, FadtConfig) {
    let platform_tables = core::iter::once(build_madt(config))
        .chain(config.hpet.as_ref().map(build_hpet))
        .collect();

    let pmbase = u32::from(config.pmbase);
    let (smi_cmd, acpi_enable, acpi_disable) = config
        .acpi_smi
        .map(|smi| (smi.smi_cmd, smi.acpi_enable, smi.acpi_disable))
        .unwrap_or((0, 0, 0));

    let fadt_config = FadtConfig {
        hw_reduced: false,
        low_power_s0: config.fadt.low_power_s0,
        arm_psci: false,
        pm_profile: config.fadt.pm_profile,
        pm1a_evt_blk: pmbase,
        pm1_evt_word_access: config.fadt.pm1_evt_word_access,
        pm1a_cnt_blk: pmbase + 0x04,
        pm_tmr_blk: pmbase + 0x08,
        gpe0_blk: pmbase + u32::from(config.gpe0_offset),
        gpe0_blk_len: config.gpe0_length,
        gpe0_byte_access: config.fadt.gpe0_byte_access,
        sci_int: config.sci_irq as u16,
        iapc_boot_arch: config.fadt.iapc_boot_arch,
        smi_cmd,
        acpi_enable,
        acpi_disable,
        reset_reg: config.fadt.reset_reg,
        x86_flags: config.fadt.flags,
        p_lvl2_lat: config.fadt.p_lvl2_lat,
        p_lvl3_lat: config.fadt.p_lvl3_lat,
        duty_offset: config.fadt.duty_offset,
        duty_width: config.fadt.duty_width,
        pm2_cnt_blk: config
            .fadt
            .pm2_cnt_offset
            .map_or(0, |offset| pmbase + u32::from(offset)),
    };

    (platform_tables, fadt_config)
}

const MADT_ALL_PROCESSORS: u8 = 0xff;
const MADT_X2APIC_ALL_PROCESSORS: u32 = 0xffff_ffff;

/// The (UID, APIC ID) of an xAPIC MADT entry; `None` needs an x2APIC entry.
fn xapic_entry(uid: usize, apic_id: u32) -> Option<(u8, u8)> {
    let id = u8::try_from(apic_id).ok().filter(|&id| id != 0xff)?;
    Some((u8::try_from(uid).ok()?, id))
}

/// Build the x86 MADT (Multiple APIC Description Table).
///
/// Local APIC entries for each CPU (x2APIC entries for IDs an xAPIC entry
/// can't hold), I/O APICs, Interrupt Source Overrides and the Local APIC NMI
/// connection. A CPU whose APIC ID fits an xAPIC entry but whose UID does
/// not makes every entry an x2APIC one: OSes ignore an x2APIC entry with an
/// ID below 0xFF when xAPIC entries are present (Linux's
/// `acpi_parse_x2apic`).
fn build_madt(config: &X86Config) -> Vec<u8> {
    use acpi_tables::Aml;
    use acpi_tables::sdt::Sdt;

    // MADT header: 36 (SDT header) + 8 (MADT-specific: LAPIC addr + flags)
    let mut madt = Sdt::new(
        *b"APIC",
        44,
        6, // MADT revision 6 (ACPI 6.5, matching FADT 6.5)
        crate::OEM_ID,
        crate::OEM_TABLE_ID,
        crate::OEM_REVISION,
    );

    // Local Interrupt Controller Address (32-bit)
    madt.write_u32(36, config.lapic_base as u32);
    // Flags: bit 0 = PCAT_COMPAT (dual 8259 present)
    let flags: u32 = if config.legacy_devices { 1 } else { 0 };
    madt.write_u32(40, flags);

    // MADT revision >= 5 interprets flag bit 1 as Online Capable for disabled
    // entries; this builder only emits enabled processors (bit 0 set).
    const LAPIC_ENABLED: u32 = 1;
    let mut x2apic = false;
    let all_x2apic = config
        .apic_ids
        .iter()
        .enumerate()
        .any(|(uid, &apic_id)| apic_id < 0xff && xapic_entry(uid, apic_id).is_none());
    for (uid, &apic_id) in config.apic_ids.iter().enumerate() {
        if let Some((uid, id)) = xapic_entry(uid, apic_id).filter(|_| !all_x2apic) {
            // Processor Local APIC (type 0, length 8)
            madt.append_slice(&[0, 8, uid, id]);
            madt.append_slice(&LAPIC_ENABLED.to_le_bytes());
        } else {
            // Processor Local x2APIC (type 9, length 16)
            x2apic = true;
            madt.append_slice(&[9, 16, 0, 0]);
            madt.append_slice(&apic_id.to_le_bytes());
            madt.append_slice(&LAPIC_ENABLED.to_le_bytes());
            madt.append_slice(&(uid as u32).to_le_bytes());
        }
    }

    // I/O APIC entries (type 1, length 12)
    for ioapic in &config.ioapics {
        madt.append(1u8);
        madt.append(12u8);
        madt.append(ioapic.id);
        madt.append(0u8);
        madt.append_slice(&(ioapic.base as u32).to_le_bytes());
        madt.append_slice(&ioapic.gsi_base.to_le_bytes());
    }

    // Interrupt Source Override entries (type 2, length 10)
    for iso in &config.isos {
        madt.append(2u8);
        madt.append(10u8);
        madt.append(iso.bus);
        madt.append(iso.source);
        madt.append_slice(&iso.gsi.to_le_bytes());
        madt.append_slice(&iso.flags.to_le_bytes());
    }

    // The Local APIC NMI input of every processor, edge-triggered active-high
    // for all processors.
    if let Some(lint) = config.lapic_nmi_lint {
        const EDGE_HIGH: u16 = 0x5;
        // Local APIC NMI (type 4, length 6)
        madt.append_slice(&[4, 6, MADT_ALL_PROCESSORS]);
        madt.append_slice(&EDGE_HIGH.to_le_bytes());
        madt.append(lint);
        if x2apic {
            // Local x2APIC NMI (type 10, length 12)
            madt.append_slice(&[10, 12]);
            madt.append_slice(&EDGE_HIGH.to_le_bytes());
            madt.append_slice(&MADT_X2APIC_ALL_PROCESSORS.to_le_bytes());
            madt.append_slice(&[lint, 0, 0, 0]);
        }
    }

    madt.update_checksum();

    let mut bytes = Vec::new();
    madt.to_aml_bytes(&mut bytes);
    bytes
}

fn build_hpet(config: &HpetConfig) -> Vec<u8> {
    use acpi_tables::Aml;
    use acpi_tables::sdt::Sdt;

    // 36-byte SDT header + 20-byte HPET body.
    let mut hpet = Sdt::new(
        *b"HPET",
        56,
        1,
        crate::OEM_ID,
        crate::OEM_TABLE_ID,
        crate::OEM_REVISION,
    );

    hpet.write_u32(36, config.timer_block_id);
    // Base Address GAS: SystemMemory (0), 64-bit, offset 0, access undefined (0).
    hpet.write_u8(40, 0);
    hpet.write_u8(41, 64);
    hpet.write_u8(42, 0);
    hpet.write_u8(43, 0);
    let addr_bytes = config.base.to_le_bytes();
    for (i, &b) in addr_bytes.iter().enumerate() {
        hpet.write_u8(44 + i, b);
    }
    hpet.write_u8(52, 0);
    hpet.write_u16(53, config.min_tick);
    hpet.write_u8(55, 0);

    hpet.update_checksum();

    let mut bytes = Vec::new();
    hpet.to_aml_bytes(&mut bytes);
    bytes
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_config() -> X86Config {
        X86Config {
            apic_ids: alloc::vec![0, 1],
            lapic_base: PC_LAPIC_BASE,
            lapic_nmi_lint: None,
            ioapics: alloc::vec![IoApicConfig::pc(0)],
            isos: alloc::vec![IsoConfig {
                bus: 0,
                source: 0,
                gsi: 2,
                flags: IsoFlags::CONFORMING.raw(),
            }],
            hpet: Some(HpetConfig {
                base: PC_HPET_BASE,
                timer_block_id: 0x8086_A201,
                min_tick: 0,
            }),
            legacy_devices: true,
            sci_irq: PC_SCI_IRQ,
            pmbase: 0x0500,
            gpe0_offset: 0x28,
            gpe0_length: 8,
            acpi_smi: None,
            fadt: X86Fadt::default(),
        }
    }

    /// The MADT subtables after the 44-byte header, as (type, bytes).
    fn madt_entries(madt: &[u8]) -> Vec<(u8, &[u8])> {
        let mut entries = Vec::new();
        let mut rest = &madt[44..];
        while let [kind, len, ..] = *rest {
            let (entry, tail) = rest.split_at(usize::from(len));
            entries.push((kind, entry));
            rest = tail;
        }
        entries
    }

    #[test]
    fn an_apic_id_above_255_gets_an_x2apic_entry() {
        let mut config = test_config();
        config.apic_ids = alloc::vec![0, 8, 0x100];
        config.lapic_nmi_lint = Some(1);
        let madt = build_madt(&config);
        let entries = madt_entries(&madt);
        let of = |kind: u8| entries.iter().filter(move |(k, _)| *k == kind);
        // Two xAPIC IDs fit a Local APIC entry; 0x100 needs an x2APIC one.
        assert_eq!(of(0).count(), 2);
        assert_eq!(of(9).count(), 1);
        assert_eq!(of(4).count(), 1);
        assert_eq!(of(10).count(), 1);
    }

    /// 384 threads, the first thread of every core first: UIDs from 255 on
    /// have APIC IDs below 0xFF too, so every CPU is an x2APIC entry with
    /// its own ID and UID.
    #[test]
    fn madt_with_uids_beyond_xapic_is_all_x2apic() {
        let mut config = test_config();
        let ids: Vec<u32> = (0..384u32)
            .map(|i| if i < 192 { 2 * i } else { 2 * (i - 192) + 1 })
            .collect();
        config.apic_ids = ids.clone();
        let madt = build_madt(&config);
        let entries = madt_entries(&madt);
        assert_eq!(entries.iter().filter(|(k, _)| *k == 0).count(), 0);
        let x2apic: Vec<_> = entries
            .iter()
            .filter(|(k, _)| *k == 9)
            .map(|(_, e)| {
                (
                    u32::from_le_bytes(e[4..8].try_into().unwrap()),
                    u32::from_le_bytes(e[12..16].try_into().unwrap()),
                )
            })
            .collect();
        assert_eq!(x2apic, ids.iter().copied().zip(0..).collect::<Vec<_>>());
    }

    #[test]
    fn bounded_assembly_never_copies_an_oversized_table_set() {
        use crate::platform::{PlatformConfig, assemble_into};
        let config = PlatformConfig::X86(test_config());
        let mut short = [0xa5; 36];
        assert_eq!(
            assemble_into(&mut short, 0x100000, &config, &[], &[]),
            Err(crate::AmlError::Capacity)
        );
        assert_eq!(short, [0xa5; 36]);
        let mut storage = [0; 4096];
        let base = 0x100000;
        let extra = [alloc::vec![0x5a; 36], alloc::vec![0xa5; 51]];
        let layout = assemble_into(&mut storage, base, &config, &[], &extra).unwrap();
        let mut exact = alloc::vec![0; layout.len];
        assert_eq!(
            assemble_into(&mut exact, base, &config, &[], &extra).unwrap(),
            layout
        );
        assert_eq!(exact, storage[..layout.len]);
        // Reported placements are the actual XSDT targets, not positions
        // inferred from the SDT lengths or their rounded sizes.
        let xsdt = (u64::from_le_bytes(storage[24..32].try_into().unwrap()) - base) as usize;
        let xsdt_len = u32::from_le_bytes(storage[xsdt + 4..xsdt + 8].try_into().unwrap()) as usize;
        let entries = &storage[xsdt + xsdt_len - 16..xsdt + xsdt_len];
        assert_eq!(layout.extra_offsets.len(), extra.len());
        for ((offset, table), entry) in layout
            .extra_offsets
            .iter()
            .zip(&extra)
            .zip(entries.as_chunks::<8>().0)
        {
            assert_eq!(base + *offset as u64, u64::from_le_bytes(*entry));
            assert_eq!(&storage[*offset..*offset + table.len()], table);
        }
        assert_eq!(
            assemble_into(&mut short, u64::MAX, &config, &[], &[]),
            Err(crate::AmlError::LengthOverflow)
        );
        assert_eq!(short, [0xa5; 36]);
    }

    #[test]
    fn gpe0_geometry_is_chipset_provided() {
        let mut config = test_config();
        config.gpe0_offset = 0x20;
        config.gpe0_length = 16;
        let (_, fadt) = build_platform_tables(&config);
        assert_eq!(fadt.gpe0_blk, 0x0520);
        assert_eq!(fadt.gpe0_blk_len, 16);
    }
}
