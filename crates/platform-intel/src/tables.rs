//! Shared Intel/x86 ACPI and SMBIOS table handoff helpers.
//!
//! Direct helpers over `fstart-acpi`/`fstart-acpi::smbios`: firmware-store
//! entries, table assembly, RSDP EBDA install, and the acpixtract
//! hex dump. Chipset flows call these in `emit_tables`; drivers and the
//! mainboard contribute fragments through the shared `AcpiDevice`
//! abstraction. There is no capability layer in between.

extern crate alloc;

use alloc::vec::Vec;

pub use fstart_acpi::smbios::SmbiosIdentity;

const RSDP_LEN: usize = 36;
const XSDT_OFF: usize = 48;
const FADT_X_DSDT_OFF: usize = 140;
const BDA_EBDA_SEG_PTR: *mut u16 = 0x040e as *mut u16;
const BDA_CONVENTIONAL_MEM_KB: *mut u16 = 0x0413 as *mut u16;
const EBDA_BASE: usize = 0x0009_f000;
const EBDA_SIZE: usize = 0x1000;
const EBDA_RSDP_OFFSET: usize = 0;

/// The BDA pointer, our EBDA, and retained ACPI allocation are known RAM;
/// arbitrary E820 reservations (including stolen memory and MMIO) are not.
#[cfg(any(test, feature = "bundle"))]
pub(crate) fn wake_readable(
    entries: &[fstart_core::services::memory_detect::E820Entry],
    acpi: Option<(u64, u64)>,
    addr: u64,
    size: usize,
) -> bool {
    use fstart_core::services::memory_detect::E820Kind;
    let Some(end) = addr.checked_add(size as u64) else {
        return false;
    };
    let inside = |(base, len): (u64, u64)| {
        addr >= base && base.checked_add(len).is_some_and(|limit| end <= limit)
    };
    (addr == BDA_EBDA_SEG_PTR as u64 && size == 2)
        || inside((EBDA_BASE as u64, EBDA_SIZE as u64))
        || acpi.is_some_and(inside)
        || entries
            .iter()
            .any(|e| e.kind == E820Kind::Ram as u32 && inside((e.addr, e.size)))
}

#[cfg(test)]
#[test]
fn reserved_is_not_permission_to_read_wake_tables() {
    use fstart_core::services::memory_detect::{E820Entry, E820Kind};
    let mut entry = E820Entry::zeroed();
    entry.addr = 0x100000;
    entry.size = 0x8000;
    entry.kind = E820Kind::Reserved as u32;
    let ok = |addr, size| wake_readable(&[entry], Some((0x102000, 0x1000)), addr, size);
    assert!(ok(0x40e, 2) && ok(EBDA_BASE as u64, 36) && ok(0x102000, 0x1000));
    assert!(!ok(0x101000, 1) && !ok(0x102000, 0x1001) && !ok(0xa0000, 1) && !ok(u64::MAX, 2));
    entry.kind = E820Kind::Ram as u32;
    assert!(wake_readable(&[entry], None, 0x101000, 1));
}

fn read_le_u64(bytes: &[u8], offset: usize) -> Option<u64> {
    let raw = bytes.get(offset..offset.checked_add(8)?)?;
    Some(u64::from_le_bytes(raw.try_into().ok()?))
}

fn acpi_table_len(table: &[u8]) -> Option<usize> {
    let raw = table.get(4..8)?;
    let len = u32::from_le_bytes(raw.try_into().ok()?) as usize;
    (len >= 36 && len <= table.len()).then_some(len)
}

fn print_hex_byte(byte: u8) {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    fstart_log::raw_write_byte(HEX[(byte >> 4) as usize]);
    fstart_log::raw_write_byte(HEX[(byte & 0x0f) as usize]);
}

fn print_acpixtract_hexdump(data: &[u8]) {
    for (offset, line) in data.chunks(16).enumerate() {
        let byte_offset = offset * 16;
        let mut w = fstart_log::writer();
        let _ = ufmt::uwrite!(w, "    {:04X}:", byte_offset);
        for byte in line {
            fstart_log::raw_write_byte(b' ');
            print_hex_byte(*byte);
        }
        for _ in line.len()..16 {
            let _ = ufmt::uwrite!(w, "   ");
        }
        let _ = ufmt::uwrite!(w, "  ");
        for byte in line {
            let ch = if byte.is_ascii_graphic() || *byte == b' ' {
                *byte
            } else {
                b'.'
            };
            fstart_log::raw_write_byte(ch);
        }
        fstart_log::raw_write_byte(b'\r');
        fstart_log::raw_write_byte(b'\n');
        fstart_log::flush();
    }
}

fn print_acpi_table(data: &[u8]) {
    let Some(len) = acpi_table_len(data) else {
        return;
    };
    let sig = &data[..4];
    // Dumping FLOG at TRACE level would log the firmware log back into itself
    // and flood the serial console.
    #[cfg(feature = "bundle")]
    if sig == fstart_acpi::flog::SIGNATURE {
        return;
    }
    let sig_str = core::str::from_utf8(sig).unwrap_or("????");
    // The writer holds the console lock; release it before the hexdump takes
    // it again per line.
    {
        let mut w = fstart_log::writer();
        let _ = ufmt::uwriteln!(w, "{} @ 0x0000000000000000", sig_str);
    }
    print_acpixtract_hexdump(&data[..len]);
    fstart_log::raw_write_byte(b'\r');
    fstart_log::raw_write_byte(b'\n');
}

fn install_rsdp_in_ebda(rsdp: &[u8]) {
    if rsdp.len() < RSDP_LEN {
        return;
    }
    // SAFETY: 0x40e is the BIOS Data Area EBDA segment pointer and
    // 0x413 is the conventional-memory size in KiB on x86 PC compatibles.
    // Put EBDA at 0x9f000, matching the low-memory e820 reservation used by
    // Pineview, then copy a low RSDP there like coreboot's low-table RSDP
    // copy. This keeps ACPI discoverable for legacy scanners in addition to
    // the Linux boot_params pointer to the high ACPI table set.
    unsafe {
        fstart_core::mmio::write16(BDA_EBDA_SEG_PTR, (EBDA_BASE >> 4) as u16);
        fstart_core::mmio::write16(BDA_CONVENTIONAL_MEM_KB, (EBDA_BASE / 1024) as u16);
        core::ptr::write_bytes(EBDA_BASE as *mut u8, 0, EBDA_SIZE);
        core::ptr::copy_nonoverlapping(
            rsdp.as_ptr(),
            (EBDA_BASE + EBDA_RSDP_OFFSET) as *mut u8,
            RSDP_LEN,
        );
    }
    fstart_log::info!(
        "ACPI: EBDA at {}, RSDP copied to {}",
        fstart_log::Hex(EBDA_BASE as u64),
        fstart_log::Hex((EBDA_BASE + EBDA_RSDP_OFFSET) as u64)
    );
}

fn print_acpi_tables_acpixtract(data: &[u8]) {
    fstart_log::info!("Printing ACPI tables in ACPICA compatible format");
    // Layout from fstart_acpi::platform::assemble(): RSDP, XSDT, DSDT, FADT,
    // then platform/extra SDTs.  RSDP is not printed by coreboot's acpidump
    // loop; it prints DSDT first, then every XSDT entry.
    if data.len() < RSDP_LEN {
        fstart_log::warn!("ACPI dump: buffer too small");
        return;
    }
    let Some(xsdt_addr) = read_le_u64(data, 24) else {
        fstart_log::warn!("ACPI dump: truncated RSDP XSDT pointer");
        return;
    };
    let Some(base_addr) = xsdt_addr.checked_sub(XSDT_OFF as u64) else {
        fstart_log::warn!(
            "ACPI dump: invalid XSDT address {}",
            fstart_log::Hex(xsdt_addr)
        );
        return;
    };
    let Some(xsdt_off) = xsdt_addr.checked_sub(base_addr).map(|v| v as usize) else {
        return;
    };
    let Some(xsdt_len) = acpi_table_len(data.get(xsdt_off..).unwrap_or(&[])) else {
        fstart_log::warn!("ACPI dump: XSDT not found at offset {}", xsdt_off);
        return;
    };
    let xsdt = &data[xsdt_off..xsdt_off + xsdt_len];
    fstart_log::info!("ACPI dump: XSDT offset {} length {}", xsdt_off, xsdt_len);
    let entries = (xsdt_len.saturating_sub(36)) / 8;
    if entries == 0 || xsdt.len() < 44 {
        fstart_log::warn!("ACPI dump: XSDT has no entries");
        return;
    }
    // Entry 0 is FADT; FADT bytes begin after DSDT, so use its DSDT pointer
    // to print DSDT before the XSDT-listed tables like coreboot does.
    let Some(fadt_addr) = read_le_u64(xsdt, 36) else {
        fstart_log::warn!("ACPI dump: truncated FADT pointer");
        return;
    };
    let Some(fadt_off) = fadt_addr.checked_sub(base_addr).map(|v| v as usize) else {
        return;
    };
    if let Some(fadt) = data
        .get(fadt_off..)
        .and_then(|tail| acpi_table_len(tail).and_then(|len| tail.get(..len)))
        && let Some(dsdt_addr) = read_le_u64(fadt, FADT_X_DSDT_OFF)
        && let Some(dsdt_off) = dsdt_addr.checked_sub(base_addr).map(|v| v as usize)
        && dsdt_off < data.len()
    {
        print_acpi_table(&data[dsdt_off..]);
    }
    for i in 0..entries {
        let off = 36 + i * 8;
        let Some(addr) = read_le_u64(xsdt, off) else {
            fstart_log::warn!("ACPI dump: truncated XSDT entry");
            return;
        };
        if let Some(table_off) = addr.checked_sub(base_addr).map(|v| v as usize)
            && table_off < data.len()
        {
            print_acpi_table(&data[table_off..]);
        }
    }
    fstart_log::info!("Done printing ACPI tables in ACPICA compatible format");
}

/// Prepare ACPI tables in a firmware-store entry.
///
/// Assembles the collected DSDT AML and extra tables via [`fstart_acpi::platform::assemble_into`]
/// into a page-aligned [`fstart_store::tag::ACPI`] entry trimmed to the
/// assembled size, installs a legacy RSDP copy in the EBDA, and hex-dumps
/// the tables. Publish the resulting addresses only after assembly succeeds.
pub fn prepare_acpi(
    store: &mut fstart_store::Store,
    platform: &fstart_acpi::platform::PlatformConfig,
    dsdt: &[u8],
    mut extra: Vec<Vec<u8>>,
    log_table: Option<Vec<u8>>,
) -> Result<fstart_core::description::AcpiTables, fstart_acpi::AmlError> {
    use fstart_core::description::{AcpiTables, Range};
    let log_index = log_table.map(|table| {
        let index = extra.len();
        extra.push(table);
        index
    });
    // Room for boards with large ACPI namespaces (dozens of devices, IORT
    // with many ID mappings) plus any large extra tables (such as FLOG); the
    // entry is trimmed to the assembled size.
    const BASE_BUF_SIZE: usize = 128 * 1024;
    let extra_bytes: usize = extra
        .iter()
        .try_fold(0usize, |acc, table| {
            acc.checked_add(table.len().next_multiple_of(16))
        })
        .ok_or(fstart_acpi::AmlError::LengthOverflow)?;
    let buf_size = BASE_BUF_SIZE
        .checked_add(extra_bytes)
        .ok_or(fstart_acpi::AmlError::LengthOverflow)?
        .next_multiple_of(0x1000);
    let entry = store
        .add(fstart_store::tag::ACPI, buf_size, 12)
        .map_err(|_| fstart_acpi::AmlError::LengthOverflow)?;
    let acpi_addr = store.address(&entry) as u64;
    // SAFETY: a fresh store entry nothing else references.
    let storage = unsafe { store.bytes_mut(&entry) };
    storage.fill(0);
    let layout = fstart_acpi::platform::assemble_into(storage, acpi_addr, platform, dsdt, &extra)?;
    let acpi_len = layout.len;
    let log = log_index.map(|i| {
        Range::new(
            acpi_addr + layout.extra_offsets[i] as u64,
            extra[i].len() as u64,
        )
    });
    store
        .resize_last(entry, acpi_len)
        .map_err(|_| fstart_acpi::AmlError::LengthOverflow)?;

    fstart_log::info!(
        "ACPI: {} bytes written to {}",
        acpi_len as u32,
        fstart_log::Hex(acpi_addr),
    );

    // Dump the ACPI tables in coreboot's ACPICA/acpixtract-compatible format.
    // SAFETY: acpi_addr points to the buffer we just wrote, acpi_len bytes are
    // valid and the buffer persists (e820-reserved or leaked).
    let acpi_data = unsafe { core::slice::from_raw_parts(acpi_addr as *const u8, acpi_len) };
    install_rsdp_in_ebda(acpi_data);
    if fstart_log::log_enabled(fstart_log::Level::Trace) {
        print_acpi_tables_acpixtract(acpi_data);
    }

    Ok(AcpiTables {
        rsdp: acpi_addr,
        region: Range::new(acpi_addr, (acpi_len as u64).next_multiple_of(0x1000)),
        log,
    })
}

/// Extra board-specific SMBIOS Type 41 entry with explicit fields (e.g.
/// non-PCI I2C input or sensor devices).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ExtraOnboardDevice<'a> {
    pub device: fstart_core::smbios::OnboardDevice<'a>,
    pub enabled: bool,
    pub instance: u8,
    pub segment: u16,
    pub bus: u8,
    pub devfn: u8,
}

/// Facts the SMBIOS writer cannot derive from the board descriptor.
pub struct SmbiosRuntime<'a> {
    /// Flash chip capacity in bytes.
    pub rom_size: u32,
    /// Raminit's DRAM inventory, when the chipset publishes one.
    pub memory: Option<fstart_core::memory_info::MemoryArray<'a>>,
    /// The board's names of the memory slots; without them they are numbered.
    pub memory_slots: &'a [&'a str],
    /// Enumerated PCI hierarchy; root-bus functions are onboard devices.
    pub pci: Option<&'a fstart_pci::PciEcam>,
    /// What the board attaches to the root ports, by function: entry `n`
    /// is 00:1c.n.
    pub ports: &'a [Option<&'static fstart_core::smbios::Attached<'static>>],
    /// Additional non-PCI / board-defined Type 41 onboard device entries.
    pub extra_onboard: &'a [ExtraOnboardDevice<'a>],
    /// Optional `(cores, threads)` override from the CPU's topology MSR
    /// (needed for hybrid Intel parts where CPUID leaf 0xB assumes uniform SMT).
    pub processor_counts: Option<(u16, u16)>,
}

/// Resolve SMBIOS Type 4 `(cores, enabled_cores, threads)` from runtime CPU
/// and MP state. When every hardware thread is online, `enabled_cores == cores`
/// (exact even on hybrid P+E CPUs). When fewer threads are online, clamps
/// `enabled_cores` to `online.max(1)` without assuming uniform SMT.
fn runtime_processor_counts(override_counts: Option<(u16, u16)>) -> (u16, u16, u16) {
    let (cores, threads) =
        override_counts.unwrap_or_else(fstart_arch::x86::boot::cpuid::cpu_core_thread_counts);
    let cores = cores.max(1);
    let threads = threads.max(cores);
    let online = fstart_arch::x86::mp::online_cpus().max(1);
    let enabled = if online >= threads {
        cores
    } else {
        cores.min(online)
    };
    (cores, enabled.max(1), threads)
}

/// SMBIOS processor family from the CPUID brand string; 0x02 is "Unknown".
fn processor_family(brand: &str) -> u16 {
    const FAMILIES: [(&str, u16); 11] = [
        ("Core(TM)2 Duo", 0xBF),
        ("Core(TM)2 Solo", 0xC0),
        ("Core(TM)2 Extreme", 0xC1),
        ("Core(TM)2 Quad", 0xC2),
        ("Core(TM) Duo", 0x28),
        ("Core(TM) Solo", 0xBD),
        ("Atom", 0x2B),
        ("Xeon", 0xB3),
        ("Celeron", 0x0F),
        ("Pentium(R) M", 0xB9),
        ("Pentium(R) 4", 0xB2),
    ];
    FAMILIES
        .iter()
        .find(|(name, _)| brand.contains(name))
        .map_or(0x02, |(_, family)| *family)
}

/// A CPU package like the executing one: Type 4 with its Type 7 caches, of
/// all its threads or, without `apic_ids`, of one core.
fn package<'a>(
    cpu: &'a fstart_arch::x86::boot::cpuid::ProcessorSnapshot,
    apic_ids: &'a [u32],
    processor_counts: Option<(u16, u16)>,
) -> fstart_acpi::smbios::Package<'a> {
    let (cores, enabled_cores, threads) = runtime_processor_counts(processor_counts);
    let clock = fstart_arch::x86::bus_clock();
    let max_speed_mhz = clock.map_or(0, |clock| clock.max_core_mhz() as u16);
    fstart_acpi::smbios::Package {
        cpu,
        apic_ids,
        cores,
        enabled_cores,
        threads,
        family: processor_family(cpu.brand()),
        upgrade: 0x02, // unknown
        external_clock_mhz: clock.map_or(0, |clock| clock.fsb_mhz as u16),
        max_speed_mhz,
        current_speed_mhz: max_speed_mhz,
    }
}

/// Physical ranges occupied by `total` bytes of DRAM: below TOLUD, plus the
/// part the chipset remapped above 4 GiB (up to `high_end`).
fn dram_ranges(total: u64, high_end: u64) -> impl Iterator<Item = (u64, u64)> {
    const FOUR_GIB: u64 = 1 << 32;
    let high = high_end.saturating_sub(FOUR_GIB).min(total);
    [(0, total - high), (FOUR_GIB, FOUR_GIB + high)]
        .into_iter()
        .filter(|(start, end)| end > start)
}

/// Types 16, 17 and 19 from raminit's slot inventory.
fn add_memory(
    tables: &mut fstart_acpi::smbios::Builder,
    memory: fstart_core::memory_info::MemoryArray<'_>,
    slots: &[&str],
    e820: &[fstart_core::services::memory_detect::E820Entry],
) {
    use alloc::format;
    let devices = memory.devices;
    tables.memory_array(u64::from(memory.max_capacity_mib) * 1024, memory.ecc);
    for (index, device) in devices.iter().enumerate() {
        let locator = match slots.get(index) {
            Some(name) => (*name).into(),
            None => format!("Channel-{}-DIMM-{}", device.channel, device.slot),
        };
        let bank_locator = format!("BANK {}", device.channel);
        tables.dimm(device, &locator, &bank_locator);
    }

    // A present/unknown DIMM must not turn the sentinel into petabytes of
    // fictitious DRAM. Types 16/17 remain useful; omit this inferred map.
    if devices
        .iter()
        .any(|device| device.size_mib.get() == fstart_core::memory_info::SIZE_UNKNOWN)
    {
        return;
    }
    let total = devices
        .iter()
        .map(|device| u64::from(device.size_mib.get()) << 20)
        .sum();
    let high_end = e820
        .iter()
        .filter(|entry| entry.kind == fstart_core::services::memory_detect::E820Kind::Ram as u32)
        .map(|entry| entry.addr.saturating_add(entry.size))
        .max()
        .unwrap_or(0);
    let modules = devices
        .iter()
        .filter(|device| device.is_populated())
        .count() as u8;
    for (start, end) in dram_ranges(total, high_end) {
        tables.mapped_range(start, end, modules);
    }
}

/// Generate and write SMBIOS tables from a static descriptor plus runtime facts.
///
/// Writes into a [`fstart_store::tag::SMBIOS`] entry trimmed to the
/// assembled size, emits all SMBIOS structures, and logs the result.
///
/// Handles:
/// - Type 0 (BIOS), Type 1 (System), Type 3 (Chassis), Type 2 (Baseboard)
/// - Type 4 (Processor) with runtime Type 7 (Cache) detection
/// - Type 9 (System Slots) for board-declared expansion slots
/// - Type 11 (OEM Strings) when the board provides one
/// - Type 16/17/19 from raminit's inventory, else Type 16 from e820 alone
/// - Type 41 (Onboard Devices) for root-bus PCI functions
/// - Type 32 (System Boot) and Type 127 (End of Table)
pub fn prepare_smbios(
    store: &mut fstart_store::Store,
    e820: &fstart_core::services::memory_detect::E820State,
    desc: &SmbiosIdentity,
    runtime: &SmbiosRuntime,
) -> Result<u64, fstart_core::services::ServiceError> {
    // 64 KiB table area after the entry point.
    const BUF_SIZE: usize = fstart_acpi::smbios::BUFFER_SIZE;
    // Page-aligned so the ACPI NVS range before it ends on a page boundary.
    let entry = store
        .add(fstart_store::tag::SMBIOS, BUF_SIZE, 12)
        .map_err(|_| fstart_core::services::ServiceError::InvalidParam)?;
    let smbios_addr = store.address(&entry) as u64;
    // SAFETY: a fresh store entry nothing else references.
    let bytes = unsafe { store.bytes_mut(&entry) };
    bytes.fill(0);

    let total_ram = e820.total_ram();
    let entries = e820.entries();
    let cpu = fstart_arch::x86::boot::cpuid::ProcessorSnapshot::read();
    let mut tables = fstart_acpi::smbios::Builder::new(
        desc,
        runtime.rom_size,
        cfg!(feature = "payload-uefi-basic"),
    );
    let sockets: Vec<Vec<u32>> = match desc.processor_sockets.len() {
        one @ 0..=1 => alloc::vec![Vec::new(); one],
        many => (0..many as u32)
            .map(|socket| {
                fstart_arch::x86::mp::online_apic_ids()
                    .filter(|id| fstart_arch::x86::cpu::intel::skylake::package_of(*id) == socket)
                    .collect()
            })
            .collect(),
    };
    for (socket, apic_ids) in (0u8..).zip(&sockets) {
        // An empty socket of several has no processor to describe.
        if sockets.len() == 1 || !apic_ids.is_empty() {
            tables.package(socket, package(&cpu, apic_ids, runtime.processor_counts));
        }
    }
    match runtime.memory {
        Some(memory) => add_memory(&mut tables, memory, runtime.memory_slots, entries),
        // Without an inventory only the capacity is known; e820 holes make
        // `0..total_ram` no address map, so Types 17/19 are omitted.
        None if total_ram != 0 => {
            tables.memory_array(total_ram / 1024, 0x02);
        }
        None => {}
    }
    // The root ports' links are as wide as their slots.
    let ports: alloc::vec::Vec<_> = (0u8..)
        .zip(runtime.ports)
        .filter_map(|(port, attached)| {
            let attached = (*attached)?;
            let lanes = match attached {
                fstart_core::smbios::Attached::Slot(slot) => slot.lanes(),
                fstart_core::smbios::Attached::Onboard(_) => 1,
            };
            Some((
                Some(fstart_pci::PciAddress::new(0, 0, 0x1c, port)),
                lanes,
                attached,
            ))
        })
        .collect();
    tables.pci_ports(&ports, runtime.pci);
    // Chipset devices are on the root bus; add-in cards sit behind bridges.
    if let Some(pci) = runtime.pci {
        tables.pci_onboard_devices(pci, |address| address.bus() == pci.bus_start());
    }
    for extra in runtime.extra_onboard {
        tables.onboard_device_raw(
            &extra.device,
            extra.enabled,
            extra.instance,
            extra.segment,
            extra.bus,
            extra.devfn,
        );
    }
    let smbios_len = tables
        .assemble_into(bytes, smbios_addr)
        .map_err(|_| fstart_core::services::ServiceError::InvalidParam)?;

    // For Linux without UEFI, which only scans the F segment.
    // SAFETY: every Intel northbridge routes C0000-FFFFF to DRAM (PAM or
    // B-unit BMISC) before ramstage, and the e820 reserves it for the
    // firmware.
    #[cfg(target_os = "none")]
    unsafe {
        fstart_acpi::smbios::publish_legacy_entry_point(bytes)
    };

    store
        .resize_last(entry, smbios_len)
        .map_err(|_| fstart_core::services::ServiceError::InvalidParam)?;

    fstart_log::info!(
        "SMBIOS: {} bytes written to {}",
        smbios_len as u32,
        fstart_log::Hex(smbios_addr),
    );
    Ok(smbios_addr)
}

#[cfg(all(test, feature = "host"))]
mod tests {
    use super::*;

    #[test]
    fn processor_family_follows_the_brand_string() {
        for (brand, family) in [
            ("Intel(R) Core(TM)2 Duo CPU     T7300  @ 2.00GHz", 0xBF),
            ("Intel(R) Atom(TM) CPU 230   @ 1.60GHz", 0x2B),
            ("Genuine Intel(R) CPU           T2400  @ 1.83GHz", 0x02),
        ] {
            assert_eq!(processor_family(brand), family, "{brand}");
        }
    }

    #[test]
    fn dram_ranges_split_at_the_remapped_window() {
        const GIB: u64 = 1 << 30;
        let ranges = |total, high_end| dram_ranges(total, high_end).collect::<alloc::vec::Vec<_>>();
        assert_eq!(ranges(2 * GIB, 2 * GIB), [(0, 2 * GIB)]);
        // 4 GiB with TOLUD at 3 GiB, 1 GiB remapped above 4 GiB.
        assert_eq!(ranges(4 * GIB, 5 * GIB), [(0, 3 * GIB), (4 * GIB, 5 * GIB)]);
    }
}
