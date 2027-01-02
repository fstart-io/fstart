//! The installed RO contract. The factory stores the same signed JSON as an
//! ordinary FFS file and next to the ROM. It describes what RO can start, not
//! the contents or length of any one release's stage.
use crate::build_plan::{BootstrapRole, BuildPlan, ImageOperation, UnitOutput};
use crate::bundle::sha256;
use crate::image_steps::{ImageError, ImageMode, Release};
use crate::plan::Span;
use crate::slots::SlotLayout;
use crate::x86_flash::X86FlashKind;
use fstart_core::ffs::{Compression, EntryContent, VerificationKey};
use fstart_ffs::FfsReader;
use fstart_ffs::builder::FinalizedExternalFile;
use fstart_ffs::root::{
    MAX_DIRECTORY_SIZE, ROOT_SIZE, Root, RootPolicy, SlotContract, StageContract, StageStart,
    authenticate_root,
};
use fstart_ffs::slot_state::{HANDOFF_VERSION, SECTOR_SIZE, Slot};
use p384::ecdsa::{
    Signature, SigningKey,
    signature::{Signer, Verifier},
};
use serde::{Deserialize, Serialize};

pub(crate) const FILE: &str = "deployment.json";
pub(crate) const UPDATE: &str = "update.bin";

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Entry {
    role: BootstrapRole,
    load_addr: u64,
    capacity: u64,
    memory_map_sha256: Option<String>,
    start: Start,
}

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
enum Start {
    Stored {
        offset: u64,
    },
    Loaded {
        compression: Compression,
        workspace: u64,
    },
}

/// The two reset images in a paired PSP ROM are alternatives, never
/// successors. A pre-DRAM entry, on the other hand, needs the entire chain.
#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
enum Entries {
    Single(Entry),
    Alternatives([Entry; 2]),
    Chain([Entry; 3]),
}

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Contract {
    format_version: u32,
    board: String,
    image_family: [u8; 16],
    public_key_sha256: String,
    handoff_version: u8,
    root_version: u16,
    /// Per independent flash image. Each half of a two-SoC ROM uses its
    /// own origin and the same slot offsets.
    flash_size: u64,
    copies: usize,
    ro: Span,
    slots: SlotLayout,
    entries: Entries,
    /// Reset mapping, prolog RAM, reserved flash and silicon-fixed files.
    platform_sha256: String,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Deployment {
    contract: Contract,
    fw_version: u32,
    security_version: u64,
}

/// The detached export needs its own signature: it travels without the
/// authenticated FFS directory that protects it inside the ROM.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Signed {
    deployment: Deployment,
    signature: Vec<u8>,
}

/// Read placement for inspection and emulator tests only. Unlike admission,
/// this does not authenticate the deployment or authorize a flash write.
pub fn inspect(bytes: &[u8]) -> Result<(String, u64, usize, SlotLayout, u64), String> {
    let signed: Signed = serde_json::from_slice(bytes).map_err(|e| e.to_string())?;
    let contract = signed.deployment.contract;
    Ok((
        contract.board,
        contract.flash_size,
        contract.copies,
        contract.slots,
        contract.ro.base,
    ))
}

fn json(value: &impl Serialize) -> Result<Vec<u8>, String> {
    serde_json::to_vec(value).map_err(|e| e.to_string())
}

impl Contract {
    pub(crate) fn new(
        plan: &BuildPlan,
        board: &str,
        family: [u8; 16],
        key: &VerificationKey,
        fixed: &[FinalizedExternalFile],
    ) -> Result<Self, String> {
        let slots = plan.slot_layout().ok_or("no slot layout")?;
        let ffs = plan.ffs_assembly()?;
        let (flash_size, copies, ro, body, platform) =
            match &plan.images.last().ok_or("no flash step")?.operation {
                ImageOperation::X86Flash(op) => {
                    let X86FlashKind::PrologBody {
                        size,
                        ffs_offset,
                        config,
                        intel,
                        ..
                    } = &op.kind
                    else {
                        return Err("slots require a split prolog and body".into());
                    };
                    let ro = Span {
                        base: *ffs_offset,
                        size: config.region_size,
                    };
                    let fixed: Vec<_> = fixed
                        .iter()
                        .map(|file| (&file.file, file.offset, sha256(&file.data)))
                        .collect();
                    let platform = json(&(
                        fstart_core::prolog::PROLOG_CONFIG_VERSION,
                        config.prolog,
                        config.prolog_ram,
                        config.body_entry,
                        intel,
                        &ffs.build.mutable_regions,
                        fixed,
                    ))?;
                    (
                        *size,
                        1,
                        ro,
                        Some((op.stage_unit.as_str(), config.body_entry)),
                        platform,
                    )
                }
                ImageOperation::XipFlash(op) => {
                    let [entry] = ffs.stages.as_slice() else {
                        return Err("expected one relocating stage".into());
                    };
                    (
                        op.flash.size,
                        1,
                        op.firmware,
                        Some((op.stage_unit.as_str(), entry.load_addr)),
                        json(&(op.flash, op.firmware, &op.stage_unit))?,
                    )
                }
                ImageOperation::AmdEfs(halves) => {
                    let first = halves.first().ok_or("missing AMD flash image")?;
                    let window = first.ffs.as_ref().ok_or("slots require an RO window")?;
                    let ro = Span {
                        base: window.offset.into(),
                        size: window.size.into(),
                    };
                    let mut reset = Vec::new();
                    for half in halves {
                        if half.slots != Some(slots)
                            || half.flash_size != first.flash_size
                            || half
                                .ffs
                                .as_ref()
                                .is_none_or(|w| w.offset != window.offset || w.size != window.size)
                        {
                            return Err(
                                "AMD flash halves have different RO or slot geometry".into()
                            );
                        }
                        reset.push((
                            half.bios_directory,
                            half.reset_destination,
                            half.reset_size,
                            half.nvram,
                        ));
                    }
                    (
                        first.flash_size.into(),
                        halves.len(),
                        ro,
                        None,
                        json(&reset)?,
                    )
                }
                _ => return Err("no slotted flash step".into()),
            };
        if ro.end()? > flash_size {
            return Err("RO window is outside the flash".into());
        }
        slots
            .validate(u32::try_from(ro.base).map_err(|_| "RO offset exceeds u32")?)
            .map_err(|e| format!("invalid deployment geometry: {e:?}"))?;
        Ok(Self {
            format_version: 1,
            board: board.into(),
            image_family: family,
            public_key_sha256: sha256(&key.key),
            handoff_version: HANDOFF_VERSION,
            root_version: Root::version(ffs.bootstrap.len()),
            flash_size,
            copies,
            ro,
            slots,
            entries: Self::entry_rules(plan, body)?,
            platform_sha256: sha256(&platform),
        })
    }

    fn entry_rules(plan: &BuildPlan, body: Option<(&str, u64)>) -> Result<Entries, String> {
        use BootstrapRole::{First, Mainstage, Postcar};
        let ffs = plan.ffs_assembly()?;
        let entry = |(name, role): &(String, BootstrapRole)| -> Result<Entry, String> {
            let UnitOutput::Executable {
                load_address,
                flat_capacity,
                ref expectations,
            } = plan.unit(name)?.output
            else {
                return Err(format!("bootstrap '{name}' is not executable"));
            };
            let stage = ffs
                .stages
                .iter()
                .find(|s| s.name == *name)
                .ok_or("missing bootstrap stage")?;
            let start = if let Some((_, address)) = body.filter(|(unit, _)| *unit == name.as_str())
            {
                if load_address != address {
                    return Err("bootstrap address differs from the prolog entry".into());
                }
                // The first file follows the sector reserved for Root and marks.
                Start::Stored {
                    offset: SECTOR_SIZE as u64,
                }
            } else {
                Start::Loaded {
                    compression: stage.compression,
                    // Prolog successors decode in their load windows. Each
                    // PSP image has a separate pre-heap scratch area.
                    workspace: match &plan.images.last().ok_or("no flash step")?.operation {
                        ImageOperation::AmdEfs(halves) => halves
                            .iter()
                            .filter(|half| half.stage_unit == *name)
                            .map(|half| half.slot_workspace)
                            .min()
                            .ok_or("no PSP image loads this stage")?,
                        ImageOperation::X86Flash(_) => flat_capacity,
                        _ => return Err("no slotted flash step".into()),
                    },
                }
            };
            Ok(Entry {
                role: *role,
                load_addr: load_address,
                capacity: flat_capacity,
                memory_map_sha256: expectations
                    .descriptor
                    .as_ref()
                    .map(|descriptor| sha256(&descriptor.bytes)),
                start,
            })
        };
        match (body, ffs.bootstrap.as_slice()) {
            (None, [a @ (_, Mainstage)]) => Ok(Entries::Single(entry(a)?)),
            (None, [a @ (_, Mainstage), b @ (_, Mainstage)]) => {
                Ok(Entries::Alternatives([entry(a)?, entry(b)?]))
            }
            (Some((unit, _)), [a @ (name, Mainstage)]) if unit == name => {
                Ok(Entries::Single(entry(a)?))
            }
            (Some((unit, _)), [a @ (name, First), b @ (_, Postcar), c @ (_, Mainstage)])
                if unit == name =>
            {
                Ok(Entries::Chain([entry(a)?, entry(b)?, entry(c)?]))
            }
            _ => Err("bootstrap roles do not match the reset path".into()),
        }
    }

    pub(crate) fn slot_size(&self) -> usize {
        self.slots.extent(Slot::A).expect("every layout has A").size as usize
    }

    /// Check the final signed descriptors, not just the input plan.
    pub(crate) fn check_slot(&self, image: &[u8]) -> Result<(), ImageError> {
        if !fstart_ffs::mark::place_is_erased(image) {
            return Err("slot image overwrites the confirmation marks".into());
        }
        let root = Root::parse(image.get(..ROOT_SIZE).ok_or("missing slot Root")?)
            .map_err(|e| format!("invalid slot Root: {e:?}"))?;
        let contract = |entry: &Entry| {
            let start = match entry.start {
                Start::Stored { .. } => StageStart::Stored,
                Start::Loaded {
                    compression,
                    workspace,
                } => StageStart::Loaded {
                    compression,
                    workspace,
                },
            };
            StageContract {
                role: entry.role.wire(),
                load_addr: entry.load_addr,
                capacity: entry.capacity,
                start,
            }
        };
        let check = |stages: SlotContract| {
            stages
                .admit(&root, |_| true)
                .ok_or("slot does not meet the installed stage contract")
        };
        let (entry, stages) = match &self.entries {
            Entries::Single(a) => (a, SlotContract::Single(contract(a))),
            Entries::Alternatives([a, b]) => {
                check(SlotContract::Single(contract(b)))?;
                (a, SlotContract::Single(contract(a)))
            }
            Entries::Chain([a, b, c]) => (a, SlotContract::Chain([a, b, c].map(contract))),
        };
        let first = check(stages)?;
        if let Start::Stored { offset } = entry.start
            && first.offset != offset
        {
            return Err("slot body offset differs from the prolog entry".into());
        }
        // A size limit must not hide a broken bootstrap or mark area.
        if image.len() > self.slot_size() {
            return Err(ImageError::SlotCapacity {
                required: image.len(),
                available: self.slot_size(),
            });
        }
        Ok(())
    }

    /// For an update, authenticate the installed contract before signing
    /// anything. Only a factory build creates a new deployment.
    pub(crate) fn prepare(
        self,
        mode: &ImageMode,
        key: &SigningKey,
        public: &VerificationKey,
    ) -> Result<(Self, Vec<u8>), String> {
        let release = match mode {
            ImageMode::Factory(release) => release,
            ImageMode::Update { installed, release } => {
                let manifest = self.installed(installed, key, public, *release)?;
                return Ok((self, manifest.to_vec()));
            }
        };
        let deployment = Deployment {
            contract: self,
            fw_version: release.map_or(0, |v| v.firmware.get()),
            security_version: release.map_or(0, |v| v.security),
        };
        let signature: Signature = key.sign(&json(&deployment)?);
        let signed = Signed {
            deployment,
            signature: signature.to_bytes().to_vec(),
        };
        let bytes = serde_json::to_vec_pretty(&signed).map_err(|e| e.to_string())?;
        Ok((signed.deployment.contract, bytes))
    }

    fn installed<'a>(
        &self,
        bytes: &'a [u8],
        key: &SigningKey,
        public: &VerificationKey,
        version: Release,
    ) -> Result<&'a [u8], String> {
        let check_version = |firmware, security| {
            if version.firmware.get() <= firmware || version.security < security {
                return Err(format!(
                    "update must exceed firmware version {firmware} and meet security version {security}"
                ));
            }
            Ok(())
        };
        let size = usize::try_from(self.flash_size).map_err(|_| "flash size exceeds memory")?;
        let public_keys = core::slice::from_ref(public);
        let manifest = if size.checked_mul(self.copies) == Some(bytes.len()) {
            let mut found = None;
            for flash in bytes.chunks_exact(size) {
                let ro = flash
                    .get(self.ro.base as usize..self.ro.end()? as usize)
                    .ok_or("missing RO window")?;
                let policy = RootPolicy {
                    image_family: self.image_family,
                    minimum_security_version: 0,
                    image_size: ro.len() as u64,
                    max_directory_size: MAX_DIRECTORY_SIZE,
                    keys: public_keys,
                };
                let root =
                    authenticate_root(&policy, ro.get(..ROOT_SIZE).ok_or("missing RO Root")?)
                        .map_err(|e| {
                            format!("installed RO key, family or layout mismatch: {e:?}")
                        })?;
                check_version(root.root().fw_version, root.root().security_version)?;
                let file = deployment_file(ro)?;
                if found.replace(file).is_some_and(|previous| previous != file) {
                    return Err("flash halves disagree on the deployment".into());
                }
                // A damaged or erased slot is recoverable. Only a signed
                // release for this machine can set a version floor.
                for slot in [Slot::A, Slot::B] {
                    let Some(extent) = self.slots.extent(slot) else {
                        continue;
                    };
                    let policy = RootPolicy {
                        image_size: extent.size.into(),
                        ..policy
                    };
                    if let Some(bytes) = flash
                        .get(extent.offset as usize..)
                        .and_then(|s| s.get(..ROOT_SIZE))
                        && let Ok(root) = authenticate_root(&policy, bytes)
                    {
                        check_version(root.root().fw_version, root.root().security_version)?;
                    }
                }
            }
            found.ok_or("missing RO deployment")?
        } else {
            bytes
        };
        if manifest.len() > 64 * 1024 {
            return Err("expected a deployment JSON file or a ROM of the installed size".into());
        }
        let signed: Signed =
            serde_json::from_slice(manifest).map_err(|e| format!("deployment JSON or ROM: {e}"))?;
        let signature =
            Signature::from_slice(&signed.signature).map_err(|_| "invalid deployment signature")?;
        key.verifying_key()
            .verify(&json(&signed.deployment)?, &signature)
            .map_err(|_| "deployment signature or signing key mismatch")?;
        if &signed.deployment.contract != self {
            return Err("deployment mismatch: board, family, flash layout, RO files or stage entry rules changed".into());
        }
        check_version(
            signed.deployment.fw_version,
            signed.deployment.security_version,
        )?;
        Ok(manifest)
    }
}

fn deployment_file(ro: &[u8]) -> Result<&[u8], String> {
    let reader = FfsReader::new(ro);
    let error = |e| format!("installed RO deployment: {e:?}");
    let anchor = reader
        .read_anchor(reader.scan_for_anchor().map_err(error)?)
        .map_err(error)?;
    if anchor.root_offset.get() != 0 {
        return Err("installed RO Root is not at offset zero".into());
    }
    let directory = reader.read_manifest(&anchor).map_err(error)?;
    let region = FfsReader::find_region(&directory, "ro").map_err(error)?;
    let entry = FfsReader::find_entry(region, FILE).map_err(error)?;
    reader.verify_entry_digests(entry, region).map_err(error)?;
    let EntryContent::File { segments, .. } = &entry.content else {
        return Err("missing deployment file".into());
    };
    reader
        .read_segment_data(&segments[0], region, entry)
        .map_err(error)
}
