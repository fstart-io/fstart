//! QEMU boot tests: what a machine is booted with for a test and what it
//! must print. They are part of the machine's run recipe
//! ([`crate::run::RunRecipe::tests`]), which platforms write next to the
//! plans for the same machines from the constants their stages log with.
//! fbuild's `boot-test` launches each the way `fbuild qemu` launches the
//! recipe; a test adds only the files of its run and the lines to check.

use serde::{Deserialize, Serialize};

/// What every guest of the boot assets prints once its kernel reached
/// userspace (ci/boot-assets: init.c and x86_64-init).
pub const GUEST_BOOTED: &str = "FSTART_CI_BOOT_SUCCESS";
/// The x86_64 guest's last line after it printed the TPM's PCRs and event log.
pub const TPM_REPORT_END: &str = "TPMTEST_END";
/// What CrabEFI logs when its boot manager returns.
pub const CRABEFI_FINISHED: &str = "Boot manager finished";

/// A disposable Linux ESP and the expected outcome of one signed update.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Update {
    Release,
    Repair,
    RefuseRunningSlot,
}

/// The two builds must trust the same key. The caller owns its temporary file.
pub fn write_update_key(out: &mut impl std::io::Write) -> Result<(), String> {
    use p384::pkcs8::EncodePrivateKey;
    let der = crate::assemble::fresh_signing_key()
        .to_pkcs8_der()
        .map_err(|e| e.to_string())?;
    out.write_all(der.as_bytes()).map_err(|e| e.to_string())
}

/// A missing confirmation would silently roll back a successful Linux boot.
/// Check the durable record, that only the target slot changed beyond the
/// variable store and journal, and that it holds the image of `capsule` and
/// one mark, as the slot confirmed last.
pub fn check_update(
    update: Update,
    plan: &crate::build_plan::BuildPlan,
    capsule: &[u8],
    before: &[u8],
    flash: &[u8],
) -> Result<(), String> {
    use fstart_ffs::mark::{self, MARK_SIZE, MARKS_OFFSET, MARKS_SIZE};
    use fstart_ffs::root::{ROOT_MAGIC, ROOT_SIZE};
    use fstart_ffs::slot_state::{Phase, SECTOR_SIZE, Slot, SlotLayout, scan_journal};
    let layout = plan.slot_layout().ok_or("missing update layout")?;
    let (a, b) = layout.state_sectors();
    let mutable_end = a.max(b) as usize + SECTOR_SIZE;
    if before.len() != flash.len() || mutable_end > flash.len() {
        return Err("invalid pflash size".into());
    }
    let (active, fallback, start, end) = match (update, layout) {
        (Update::RefuseRunningSlot, SlotLayout::RoA { .. }) => {
            // No trial journal writes or firmware changes. The EFI store
            // below the journal is expected to change on this path.
            return if before[a as usize..] == flash[a as usize..] {
                Ok(())
            } else {
                Err("running RO/A slot or journal was modified".into())
            };
        }
        (Update::Release, SlotLayout::RoAB { slot_b, .. }) => {
            (Slot::B, Slot::A, slot_b.offset, slot_b)
        }
        (Update::Repair, SlotLayout::RoA { slot_a, .. }) => {
            (Slot::A, Slot::Recovery, slot_a.offset, slot_a)
        }
        _ => return Err("wrong layout for update test".into()),
    };
    let start = start as usize;
    let end = end.offset as usize + end.size as usize;
    if end > flash.len()
        || mutable_end > start
        || before[mutable_end..start] != flash[mutable_end..start]
        || before[end..] != flash[end..]
    {
        return Err("update changed flash outside its reserved regions".into());
    }
    let mut slot = flash[start..end].to_vec();
    let digest = fstart_crypto::digest::hash_sha256(&slot[..ROOT_SIZE]);
    let marks: &[u8; MARKS_SIZE] = slot[MARKS_OFFSET..][..MARKS_SIZE]
        .try_into()
        .expect("size of the slice");
    // The other slot of RO/A/B has the first mark, from the image builder.
    let counter = if fallback == Slot::A { 2 } else { 1 };
    if mark::counter(marks, &digest) != Some(counter) {
        return Err(format!(
            "the updated slot has no mark with counter {counter}"
        ));
    }
    slot[MARKS_OFFSET..][..MARK_SIZE].fill(fstart_ffs::slot_state::ERASED_BYTE);
    let image = (capsule.windows(ROOT_MAGIC.len())).position(|bytes| bytes == ROOT_MAGIC);
    if image.and_then(|at| capsule.get(at..at + slot.len())) != Some(&slot[..]) {
        return Err("the updated slot is not the capsule's image and one mark".into());
    }
    let sector = |offset: u32| {
        flash
            .get(offset as usize..)
            .and_then(|s| s.get(..SECTOR_SIZE))
            .ok_or("truncated journal")
    };
    let scan = scan_journal(sector(a)?, sector(b)?);
    if let Some(record) = scan.record()
        && record.phase == Phase::Stable
        && record.is_confirmed()
        && record.active_slot == active
        && record.fallback_slot == fallback
        && record.fw_version == 2
        && record.last_attempt_status == 0
        && record.last_attempt_ver == 2
    {
        return Ok(());
    }
    Err(format!("update not confirmed: {:?}", scan.status))
}

/// A file of the boot assets (`nix build .#boot-assets`, ci/boot-assets).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Asset {
    Riscv64Linux,
    OpenSbi,
    Aarch64Linux,
    /// TF-A BL31 for the virt machine.
    Bl31,
    /// sbsa-ref's secure flash: TF-A BL1 and its FIP.
    SbsaSecureFlash,
    Armv7Linux,
    OrangePiR1Dtb,
    /// GPT disk with GRUB on an ESP, booting the x86_64 guest.
    UefiDisk,
    /// Linux requests the staged update through efivarfs and warm-reboots.
    CapsuleDisk(Update),
    /// GRUB on an El Torito CD, booting the x86_64 guest.
    BiosIso,
    /// The same hybrid image as a hard disk: GRUB from its MBR.
    BiosDisk,
    /// SeaBIOS as a coreboot payload, and the files it reads.
    SeaBios,
    SeaVgaBios,
    SeaBiosSerconPort,
}

impl Asset {
    /// The device tree of this name, if the boot assets have it.
    #[must_use]
    pub fn device_tree(name: &str) -> Option<Self> {
        [Self::OrangePiR1Dtb]
            .into_iter()
            .find(|asset| asset.path().rsplit('/').next() == Some(name))
    }

    /// Its path in the boot assets.
    #[must_use]
    pub const fn path(self) -> &'static str {
        match self {
            Self::Riscv64Linux => "riscv64/Image",
            Self::OpenSbi => "riscv64/fw_dynamic.bin",
            Self::Aarch64Linux => "aarch64/Image",
            Self::Bl31 => "aarch64/bl31.bin",
            Self::SbsaSecureFlash => "aarch64/sbsa-secure.pflash",
            Self::Armv7Linux => "armv7/zImage",
            Self::OrangePiR1Dtb => "armv7/sun8i-h2-plus-orangepi-r1.dtb",
            Self::UefiDisk => "x86_64/uefi.img",
            Self::CapsuleDisk(_) => "x86_64/capsule.img",
            Self::BiosIso => "x86_64/bios.iso",
            Self::BiosDisk => "x86_64/bios.img",
            Self::SeaBios => "seabios/bios.bin.elf",
            Self::SeaVgaBios => "seabios/vgabios.bin",
            Self::SeaBiosSerconPort => "seabios/sercon-port",
        }
    }
}

/// A boot asset bound to a test's run, by the names `fbuild qemu` takes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Binding {
    /// The plan's or the run recipe's input of this name
    /// (`--input NAME=PATH`).
    Input(String, Asset),
    /// A file handed to a coreboot payload (`--payload-file NAME=PATH`).
    PayloadFile(String, Asset),
    /// The disk the recipe attaches (`--disk`). The guest boots a copy.
    Disk(Asset),
}

impl Binding {
    #[must_use]
    pub fn asset(&self) -> Asset {
        match self {
            Self::Input(_, asset) | Self::PayloadFile(_, asset) | Self::Disk(asset) => *asset,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum TpmFamily {
    Tpm12,
    Tpm20,
}

/// A PCR bank.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Bank {
    Sha1,
    Sha256,
    Sha384,
    Sha512,
}

impl Bank {
    pub const ALL: [Self; 4] = [Self::Sha1, Self::Sha256, Self::Sha384, Self::Sha512];

    /// Its name, as swtpm and Linux spell it.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Sha1 => "sha1",
            Self::Sha256 => "sha256",
            Self::Sha384 => "sha384",
            Self::Sha512 => "sha512",
        }
    }
}

/// A fresh software TPM, attached as the recipe's TPM device.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Tpm {
    pub family: TpmFamily,
    /// The PCR banks a TPM 2.0 allocates.
    pub banks: Vec<Bank>,
}

/// Boot with a [`Tpm`]; the guest's event log must replay to the PCRs it
/// reads, cover exactly the TPM's banks and hold `events`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MeasuredBoot {
    pub tpm: Tpm,
    /// Events the log must hold: (`measure::kind`, PCR).
    pub events: Vec<(u32, u32)>,
}

/// RW slot targeted by a boot-test corruption ([`BootTest::damage`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum TargetSlot {
    A,
    B,
}

/// Corruption the boot-test harness applies to a copy of a slot-layout flash
/// image before booting QEMU. Never exposed as a user-facing build option.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SlotDamage {
    /// Corrupt a byte inside the slot's signed `Root` at offset 0.
    CorruptRoot,
    /// Corrupt a byte inside the slot's `stage` entry while leaving `Root` intact.
    CorruptStage,
    /// Corrupt a byte of the slot's payload file, which only the stage checks.
    CorruptPayload,
}

/// A reset of the machine while it runs. CMOS keeps its contents.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Reset {
    /// Once this line appears, after the reset before.
    pub after: String,
    /// Clear the slots' tries first, as an empty battery does.
    pub lose_cmos: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BootTest {
    /// Unique per board.
    pub name: String,
    /// The payload the plan of this test is selected with.
    pub payload: String,
    /// Platform-owned build options (`--option NAME=VALUE`) for this test's plan.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub options: std::collections::BTreeMap<String, String>,
    /// Slot corruptions applied to a copy of the flash image before launching QEMU.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub damage: Vec<(TargetSlot, SlotDamage)>,
    /// Resets in this order. The machine must have a QEMU monitor on its console.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub resets: Vec<Reset>,
    /// `-smp` for this run, verbatim like [`crate::run::RunRecipe::smp`].
    pub smp: Option<String>,
    pub bindings: Vec<Binding>,
    /// Lines that must appear.
    pub expect: Vec<String>,
    /// Lines that must not.
    pub reject: Vec<String>,
    /// Boot deadline in seconds, when the runner's default is too short.
    pub timeout: Option<u64>,
    pub measured: Option<MeasuredBoot>,
}

impl BootTest {
    #[must_use]
    pub fn new(name: &str, payload: &str) -> Self {
        Self {
            name: name.into(),
            payload: payload.into(),
            options: std::collections::BTreeMap::new(),
            damage: Vec::new(),
            resets: Vec::new(),
            smp: None,
            bindings: Vec::new(),
            expect: Vec::new(),
            reject: Vec::new(),
            timeout: None,
            measured: None,
        }
    }

    /// Pass a platform-owned build option (`--option NAME=VALUE`) when
    /// resolving this test's plan.
    #[must_use]
    pub fn option(mut self, name: impl Into<String>, value: impl Into<String>) -> Self {
        self.options.insert(name.into(), value.into());
        self
    }

    /// Corrupt `slot` in a copy of the flash image before launching QEMU.
    #[must_use]
    pub fn damage(mut self, slot: TargetSlot, kind: SlotDamage) -> Self {
        self.damage.push((slot, kind));
        self
    }

    /// Reset the machine once `line` appears, after the reset before.
    #[must_use]
    pub fn reset_after(mut self, line: impl Into<String>) -> Self {
        self.resets.push(Reset {
            after: line.into(),
            lose_cmos: false,
        });
        self
    }

    /// As [`Self::reset_after`], and CMOS loses its contents.
    #[must_use]
    pub fn lose_cmos_after(mut self, line: impl Into<String>) -> Self {
        self.resets.push(Reset {
            after: line.into(),
            lose_cmos: true,
        });
        self
    }

    #[must_use]
    pub fn expect(mut self, line: impl Into<String>) -> Self {
        self.expect.push(line.into());
        self
    }

    #[must_use]
    pub fn reject(mut self, line: impl Into<String>) -> Self {
        self.reject.push(line.into());
        self
    }

    /// Bind `asset` to the input `name`.
    #[must_use]
    pub fn input(mut self, name: &str, asset: Asset) -> Self {
        self.bindings.push(Binding::Input(name.into(), asset));
        self
    }

    #[must_use]
    pub fn payload_file(mut self, name: &str, asset: Asset) -> Self {
        self.bindings.push(Binding::PayloadFile(name.into(), asset));
        self
    }

    #[must_use]
    pub fn disk(mut self, asset: Asset) -> Self {
        self.bindings.push(Binding::Disk(asset));
        self
    }

    #[must_use]
    pub fn smp(mut self, smp: impl Into<String>) -> Self {
        self.smp = Some(smp.into());
        self
    }

    #[must_use]
    pub fn timeout(mut self, seconds: u64) -> Self {
        self.timeout = Some(seconds);
        self
    }

    #[must_use]
    pub fn measured(mut self, measured: MeasuredBoot) -> Self {
        self.measured = Some(measured);
        self
    }
}
