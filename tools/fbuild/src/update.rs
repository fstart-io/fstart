// SPDX-License-Identifier: MIT OR Apache-2.0
//! Verify against the current boot, without opening a programmer until --apply.

#[derive(clap::Args)]
pub struct Args {
    /// Padded, signed slot update image (single-slot or RMAP dual-slot `.update.bin`),
    /// not a whole ROM or an EFI capsule.
    image: std::path::PathBuf,
    /// Install after verification. By default only check the image.
    #[arg(long)]
    apply: bool,
}

#[cfg(not(target_os = "linux"))]
pub fn run(_: Args) -> Result<(), Box<dyn std::error::Error>> {
    Err("direct slot update requires Linux".into())
}

#[cfg(not(target_os = "linux"))]
pub fn recover() -> Result<(), Box<dyn std::error::Error>> {
    Err("a recovery request requires Linux".into())
}

#[cfg(target_os = "linux")]
pub use linux::{recover, run};

#[cfg(target_os = "linux")]
mod linux {
    use super::Args;
    use embassy_futures::block_on;
    use fstart_core::services::{FlashRegion, ServiceError};
    use fstart_ffs::capsule::select_rmap_target;
    use fstart_ffs::install::{Install, Verified};
    use fstart_ffs::mark;
    use fstart_ffs::root::ROOT_SIZE;
    use fstart_ffs::slot_state::{MARKS_OFFSET, MARKS_SIZE, SECTOR_SIZE, Slot, SlotExtent};
    use fstart_ffs::update_table::UpdateTable;
    use fstart_options::cmos::SLOT_TRIES;
    use fstart_stage::slot::{RwSlot, tries};
    use rflasher_chips::ChipDatabase;
    use rflasher_core::flash::{
        FlashContext, FlashDevice, SpiFlashDevice, probe_detailed, spi_read,
    };
    use rflasher_core::programmer::FlashAccess;
    use rflasher_core::{protocol, sfdp};
    use rflasher_internal::{
        AnyChipset, InternalOptions, InternalProgrammer, InternalSpi, SpiMode, detect_chipset,
    };
    use std::cell::RefCell;
    use std::fs::{self, File};
    use std::os::unix::fs::FileExt;

    type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
    const TABLE: &str = "/sys/firmware/acpi/tables/FSTU";
    const CMOS: &str = "/sys/bus/nvmem/devices/cmos_nvram0/nvmem";

    /// The policy of the firmware that runs, never one from a file.
    fn booted_policy() -> Result<UpdateTable> {
        let bytes = fs::read(TABLE).map_err(|e| format!("cannot read this boot's {TABLE}: {e}"))?;
        Ok(UpdateTable::parse(&bytes).ok_or("invalid firmware update table")?)
    }

    /// The tries and the recovery request, for one writer at a time.
    fn open_cmos() -> Result<File> {
        let cmos = File::options()
            .read(true)
            .write(true)
            .open(CMOS)
            .map_err(|e| format!("cannot open {CMOS} for the slot record: {e}"))?;
        cmos.try_lock()
            .map_err(|e| format!("cannot acquire exclusive update lock: {e}"))?;
        Ok(cmos)
    }

    pub fn recover() -> Result<()> {
        let boot = booted_policy()?.boot;
        if boot.running_slot == Slot::Recovery {
            return Err("RO recovery is running already: install the update now".into());
        }
        let cmos = open_cmos()?;
        Attempts::read(&cmos)?.request_recovery(&cmos)?;
        println!(
            "The next reset starts RO recovery once. Running slot {} until then.",
            boot.running_slot.name()
        );
        Ok(())
    }

    pub fn run(args: Args) -> Result<()> {
        let table = booted_policy()?;
        let boot = &table.boot;
        let target = boot
            .destination()
            .ok_or("no replaceable slot this boot (trial or no inactive slot)")?;
        let raw = fs::read(&args.image).map_err(|e| format!("{}: {e}", args.image.display()))?;
        let image = if raw.len() == target.size as usize {
            raw.as_slice()
        } else {
            select_rmap_target(&raw, boot.target, target.size as usize)
                .map(|(_, slice)| slice)
                .ok_or("update image size or RMAP target does not match the inactive slot")?
        };
        let slot_base = (1u64 << 32)
            .checked_sub(u64::from(table.chip_size))
            .and_then(|base| base.checked_add(u64::from(table.origin)))
            .and_then(|base| base.checked_add(u64::from(target.offset)))
            .ok_or("slot base address overflow")?;
        let release = Verified::authenticate_with(
            boot,
            table.capacity,
            &table.trust,
            &table.contract,
            image,
            |name, offset, bytes| {
                let kind = fstart_fsp::Kind::from_file_name(name)
                    .ok_or(fstart_ffs::root::RootError::PolicyRejected)?;
                let expected = slot_base
                    .checked_add(offset)
                    .and_then(|addr| u32::try_from(addr).ok())
                    .ok_or(fstart_ffs::root::RootError::OutOfBounds)?;
                fstart_fsp::Component::verify_in_place(bytes, kind, expected)
                    .map(|_| ())
                    .map_err(|_| fstart_ffs::root::RootError::PolicyRejected)
            },
        )
        .map_err(|e| format!("slot image rejected: {e:?}"))?;
        let version = release.fw_version();
        let install = release
            .authorize()
            .ok_or("firmware version below the running release")?;
        println!(
            "Verified release {version} for slot {} at chip offset {:#x} ({:#x} bytes), running {}",
            boot.target.name(),
            table.origin + target.offset,
            target.size,
            boot.running_slot.name()
        );
        if !args.apply {
            println!("Check only. No flash or CMOS access.");
            return Ok(());
        }

        let cmos = open_cmos()?;
        let tries = Attempts::read(&cmos)?;
        let chipset = detect_chipset()?.ok_or("no internal flash programmer")?;
        let programmer = match &chipset {
            AnyChipset::Intel(c) => {
                // Hardware sequencing can span multiple physical chips.
                let mode = if c.chipset_type().supports_hwseq() {
                    SpiMode::HardwareSequencing
                } else {
                    SpiMode::SoftwareSequencing
                };
                InternalProgrammer::from_intel_chipset(c, InternalOptions::new().with_mode(mode))?
            }
            AnyChipset::Amd(c) => InternalProgrammer::from_amd_chipset(c)?,
        };
        let update = Update {
            table: &table,
            target,
            install,
            image,
            cmos: &cmos,
            tries,
        };
        match (chipset, programmer) {
            (AnyChipset::Intel(c), InternalProgrammer::HardwareSequencing(device))
                if device.size() == table.chip_size
                    && device.erase_granularity() != SECTOR_SIZE as u32 =>
            {
                // HSFS.BERASE can report 256 bytes even on a 4 KiB part.
                // Release the controller before reopening it. A locked menu
                // can allow RDID but not SFDP, so use the common operations
                // of all matching parts. One chip must cover the whole flash.
                eprintln!(
                    "Hardware erase size is {} bytes; checking SPI chip geometry",
                    device.erase_granularity()
                );
                drop(device);
                let options = InternalOptions::new().with_mode(SpiMode::SoftwareSequencing);
                let InternalProgrammer::Spi(mut master) =
                    InternalProgrammer::from_intel_chipset(&c, options)?
                else {
                    return Err("software sequencing unavailable".into());
                };
                let context =
                    block_on(probe_detailed(&mut master, &ChipDatabase::new()))?.into_context();
                update.spi(master, context)?;
            }
            (_, InternalProgrammer::HardwareSequencing(device)) => {
                update.apply(device, |d, at, buf| block_on(d.read(at, buf)))?
            }
            (_, InternalProgrammer::Spi(mut master)) => {
                let (vendor, part) = block_on(protocol::read_jedec_id(&mut master))?;
                let info = block_on(sfdp::probe(&mut master))?;
                if info.total_size() != u64::from(table.chip_size) {
                    return Err("SPI flash density disagrees with firmware".into());
                }
                update.spi(
                    master,
                    FlashContext::new(sfdp::to_flash_chip(&info, vendor, part)),
                )?;
            }
        }
        println!("Installed slot {} for trial on reboot.", boot.target.name());
        Ok(())
    }

    struct Update<'a> {
        table: &'a UpdateTable,
        target: SlotExtent,
        install: Install,
        image: &'a [u8],
        cmos: &'a File,
        tries: Attempts,
    }

    impl Update<'_> {
        fn spi(self, master: InternalSpi, context: FlashContext) -> Result<()> {
            let device = SpiFlashDevice::new(master, context.clone());
            device.check_writable()?;
            // Read back over SPI, not a possibly stale mapped ROM window.
            self.apply(device, |d, at, buf| {
                block_on(spi_read(d.master(), &context, at, buf))
            })
        }

        fn apply<D: FlashDevice, R: FnMut(&mut D, u32, &mut [u8]) -> rflasher_core::Result<()>>(
            self,
            mut device: D,
            mut read: R,
        ) -> Result<()> {
            let table = self.table;
            if device.size() != table.chip_size || device.erase_granularity() != SECTOR_SIZE as u32
            {
                return Err(format!(
                    "flash size/erase {:#x}/{:#x}, expected {:#x}/{:#x}",
                    device.size(),
                    device.erase_granularity(),
                    table.chip_size,
                    SECTOR_SIZE
                )
                .into());
            }
            // The programmer discounts clearable ranges. Every page from
            // the start of RO through the reset vector must deny writes.
            for page in (table.origin + table.capacity..table.chip_size).step_by(SECTOR_SIZE) {
                if !matches!(
                    device.check_access(FlashAccess::Modify, page, 1),
                    Err(rflasher_core::Error::RegionProtected)
                ) {
                    return Err(format!("RO flash protection missing at {page:#x}").into());
                }
            }
            let start = table.origin + self.target.offset;
            device.check_access(FlashAccess::Read, start, self.target.size)?;
            device.check_access(FlashAccess::Modify, start, self.target.size)?;
            device.validate_write(start, ROOT_SIZE)?;
            device.validate_write(start + ROOT_SIZE as u32, self.image.len() - ROOT_SIZE)?;
            // Do not sacrifice a fallback if the physical mapping is wrong or
            // another writer changed the running image since RO selected it.
            let boot = &table.boot;
            if let Some(active) = boot.layout.extent(boot.running_slot) {
                let mut sector = [0; SECTOR_SIZE];
                read(&mut device, table.origin + active.offset, &mut sector)?;
                let marks = sector[MARKS_OFFSET..][..MARKS_SIZE].try_into()?;
                if fstart_crypto::hash_sha256(&sector[..ROOT_SIZE]) != boot.running_root_digest
                    || mark::counter(marks, &boot.running_root_digest).is_none()
                {
                    return Err("running slot no longer matches the confirmed boot".into());
                }
            }
            let mut flash = Flash {
                device,
                read,
                origin: table.origin,
                target: self.target,
            };
            self.install
                .write(&mut flash, self.image, |slot, digest| {
                    self.tries
                        .renew(self.cmos, slot, digest)
                        .inspect_err(|e| eprintln!("CMOS: {e}"))
                        .is_ok()
                })
                .map_err(|e| format!("slot installation failed: {e:?}"))?;
            Ok(())
        }
    }

    /// The installer sees RO's coordinates. The programmer sees physical chip
    /// addresses. Expose only the replacement slot through this adapter.
    struct Flash<D, R> {
        device: D,
        read: R,
        origin: u32,
        target: SlotExtent,
    }

    impl<D, R> Flash<D, R> {
        fn address(&self, offset: u32, size: usize) -> std::result::Result<u32, ServiceError> {
            let at = offset
                .checked_sub(self.target.offset)
                .ok_or(ServiceError::InvalidParam)?;
            if self
                .target
                .size
                .checked_sub(at)
                .is_none_or(|left| size > left as usize)
            {
                return Err(ServiceError::InvalidParam);
            }
            Ok(self.origin + offset)
        }
    }

    fn io(operation: &'static str, at: u32) -> impl FnOnce(rflasher_core::Error) -> ServiceError {
        move |error| {
            eprintln!("SPI {operation} at {at:#x}: {error}");
            ServiceError::IoError
        }
    }

    impl<D: FlashDevice, R: FnMut(&mut D, u32, &mut [u8]) -> rflasher_core::Result<()>> FlashRegion
        for Flash<D, R>
    {
        fn read(&mut self, offset: u32, bytes: &mut [u8]) -> std::result::Result<(), ServiceError> {
            let at = self.address(offset, bytes.len())?;
            (self.read)(&mut self.device, at, bytes).map_err(io("read", at))
        }

        fn program(&mut self, offset: u32, bytes: &[u8]) -> std::result::Result<(), ServiceError> {
            let at = self.address(offset, bytes.len())?;
            block_on(self.device.write(at, bytes)).map_err(io("program", at))
        }

        fn erase(&mut self, offset: u32, length: u32) -> std::result::Result<(), ServiceError> {
            let at = self.address(offset, length as usize)?;
            block_on(self.device.erase(at, length)).map_err(io("erase", at))
        }
    }

    // Linux rtc-cmos exposes bank 0 starting just after the 14 clock bytes.
    // Stage only the tries record so a failed read cannot become a CMOS write.
    const TRIES_OFFSET: u64 = SLOT_TRIES as u64 - 14;
    struct Attempts(RefCell<[u8; tries::RECORD_SIZE]>);

    impl Attempts {
        fn read(file: &File) -> Result<Self> {
            let mut record = [0; tries::RECORD_SIZE];
            file.read_exact_at(&mut record, TRIES_OFFSET)?;
            Ok(Self(RefCell::new(record)))
        }

        fn renew(self, file: &File, slot: Slot, digest: &[u8; 32]) -> Result<()> {
            let slot = RwSlot::from_slot(slot).ok_or("invalid trial slot")?;
            if !tries::renew(&self, slot, digest) {
                return Err("cannot prepare slot tries".into());
            }
            self.commit(file)
        }

        fn request_recovery(self, file: &File) -> Result<()> {
            if !tries::request_recovery(&self) {
                return Err("no valid slot record in CMOS: reset once, then ask again".into());
            }
            self.commit(file)
        }

        fn commit(self, file: &File) -> Result<()> {
            let record = self.0.into_inner();
            file.write_all_at(&record, TRIES_OFFSET)?;
            if Self::read(file)?.0.into_inner() != record {
                return Err("the slot record did not read back".into());
            }
            Ok(())
        }
    }

    impl tries::Storage for Attempts {
        fn load_record(&self) -> [u8; tries::RECORD_SIZE] {
            *self.0.borrow()
        }
        fn store_record(&self, record: &[u8; tries::RECORD_SIZE]) {
            *self.0.borrow_mut() = *record;
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        /// The file stands in for the RTC's nvmem device.
        #[test]
        fn a_recovery_request_needs_a_record_and_keeps_the_tries() {
            let file = tempfile::tempfile().unwrap();
            file.set_len(0x80 - 14).unwrap();
            let read = || Attempts::read(&file).unwrap();
            let lost = read().0.into_inner();
            assert!(read().request_recovery(&file).is_err());
            assert_eq!(read().0.into_inner(), lost);

            // What RO leaves after a confirmed boot and one try of an update.
            let ro = read();
            tries::restore(&ro);
            let digest = fstart_crypto::hash_sha256(b"update");
            assert!(tries::take(&ro, RwSlot::B, &digest));
            ro.commit(&file).unwrap();
            let left = tries::left(&read(), RwSlot::B, &digest);
            let before = read().0.into_inner();
            read().request_recovery(&file).unwrap();
            let after = read().0.into_inner();
            // One byte, so a power cut leaves one or the other.
            assert_eq!(
                before.iter().zip(after).filter(|(a, b)| **a != *b).count(),
                1
            );
            assert_eq!(tries::left(&read(), RwSlot::B, &digest), left);
            assert!(tries::take_recovery(&read(), true));
        }
    }
}
