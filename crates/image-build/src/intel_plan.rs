//! Fixed Intel CAR/postcar/ramstage reservation model.
//!
//! This is the X61 pre-link geometry boundary, not an initialization graph or
//! authentication policy. The fixed runtime flow consumes its linked descriptor.

use crate::layout::EncodedLayout;
use crate::linker::{CarEntry, X86BodyShape, X86PrologBody};
use crate::plan::Span;
use fstart_core::layout::RegionKind;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct StageReservation {
    pub image: Span,
    pub writable: Span,
    pub stack: u64,
    pub heap: u64,
}

impl StageReservation {
    fn validate(self) -> Result<(), String> {
        if self.stack == 0 || !self.stack.is_multiple_of(16) || !self.heap.is_multiple_of(16) {
            return Err("stack must be nonzero; stack/heap must be 16-byte aligned".into());
        }
        let occupied = self
            .stack
            .checked_add(self.heap)
            .ok_or("stack/heap overflow")?;
        if occupied >= self.writable.size {
            return Err("stage budgets leave no data/BSS capacity".into());
        }
        Ok(())
    }

    /// Whole future runtime footprint. Bootstrap decoding may also place its
    /// compressed input here, after initialized output and before stage entry.
    pub fn load_window(self) -> Result<Span, String> {
        if self.image.end()? != self.writable.base {
            return Err("RAM stage image and writable reservations must be adjacent".into());
        }
        let end = self.writable.end()?;
        Ok(Span {
            base: self.image.base,
            size: end - self.image.base,
        })
    }

    pub fn stack_span(self) -> Span {
        Span {
            base: self.writable.base + self.writable.size - self.stack,
            size: self.stack,
        }
    }

    pub fn heap_span(self) -> Option<Span> {
        (self.heap != 0).then(|| Span {
            base: self.stack_span().base - self.heap,
            size: self.heap,
        })
    }
}

/// Closed family roles: metadata cannot reorder stages or invent transitions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum IntelStage {
    Bootblock,
    Postcar,
    Ramstage,
}

impl core::str::FromStr for IntelStage {
    type Err = String;
    fn from_str(value: &str) -> Result<Self, String> {
        match value {
            "bootblock" => Ok(Self::Bootblock),
            "postcar" => Ok(Self::Postcar),
            "ramstage" => Ok(Self::Ramstage),
            _ => Err("expected bootblock, postcar or ramstage".into()),
        }
    }
}

impl IntelStage {
    pub fn name(self) -> &'static str {
        match self {
            Self::Bootblock => "bootblock",
            Self::Postcar => "postcar",
            Self::Ramstage => "ramstage",
        }
    }
}

/// How the reset path gets cache-as-RAM.
#[derive(Debug, Clone, Copy, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum CacheAsRam {
    /// fstart's own setup, for the bootblock's writable reservation.
    Native,
    /// The FSP-T component at `fsp_t` sets up `window`. The bootblock owns
    /// its writable reservation in it; the FSP works in the rest.
    Fsp { fsp_t: u64, window: Span },
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub struct IntelReservations {
    pub cache_as_ram: CacheAsRam,
    pub flash: Span,
    /// Full BIOS mapping used by media identity and postcar ROM caching.
    /// Actual bootblock storage is measured after link; no slot is deducted here.
    pub firmware: Span,
    /// Static bootstrap envelope, additionally limited by trained RAM at boot.
    pub bootstrap_ram: Span,
    pub bootblock: StageReservation,
    pub postcar: StageReservation,
    pub ramstage: StageReservation,
    /// Persistent low-memory exclusion including the architecture handoff page.
    pub low_memory: Span,
    /// Firmware store window. The bootblock creates the store at its base
    /// once DRAM is up; the ramstage keeps only the used part reserved.
    pub store: Span,
}

/// Early ROM WP MTRR, following coreboot's CACHE_ROM_SIZE in cpu/x86/mtrr.h.
/// Flash geometry is physical; this is a cache policy ending at 4 GiB.
/// The cache window can include unmapped ROM or cover only the top of a large ROM.
pub(crate) fn rom_cache_window(flash_size: u64, car: Span) -> Result<Span, String> {
    const TOP: u64 = 1 << 32;
    if !(4096..=TOP).contains(&flash_size) {
        return Err("invalid ROM size".into());
    }
    let gap = TOP
        .checked_sub(car.end()?)
        .filter(|gap| *gap >= 4096)
        .ok_or("no page above CAR for ROM MTRR")?;
    let size = flash_size
        .next_power_of_two()
        .min(1 << gap.ilog2())
        .min(16 << 20);
    Ok(Span {
        base: TOP - size,
        size,
    })
}

impl IntelReservations {
    /// Family policy projects concrete checks; the ELF validator has no roles.
    pub fn elf_expectations(
        &self,
        role: IntelStage,
        platform: fstart_core::Platform,
    ) -> Result<crate::elf::Expectations, String> {
        use crate::elf::{Architecture, Descriptor, Expectations};
        self.validate()?;
        let stage = self.stage(role);
        let boot = role == IntelStage::Bootblock;
        let mut symbols = std::collections::BTreeMap::from([
            ("_stack_bottom".into(), stage.stack_span().base),
            ("_stack_top".into(), stage.stack_span().end()?),
        ]);
        if let Some(heap) = stage.heap_span() {
            symbols.insert("_FSTART_HEAP".into(), heap.base);
        }
        Ok(Expectations {
            architecture: if platform == fstart_core::Platform::X86 {
                Architecture::X86
            } else {
                Architecture::X86_64
            },
            elf64: platform != fstart_core::Platform::X86,
            little_endian: true,
            stored: vec![stage.image],
            runtime: vec![stage.image, stage.writable],
            identity_mapping: !boot,
            entry: Some(if boot { 0xfffffff0 } else { stage.image.base }),
            copy: None,
            descriptor: Some(Descriptor {
                section: ".fstart.layout".into(),
                start_symbol: "_fstart_layout_start".into(),
                end_symbol: "_fstart_layout_end".into(),
                bytes: self.descriptor(role)?.as_bytes().to_vec(),
                reservation: stage.image,
            }),
            stored_flags: None,
            symbols,
            stack_audit: self.stack_audit(role),
        })
    }

    pub fn stack_audit(&self, role: IntelStage) -> Option<crate::stack_audit::StackAudit> {
        (role != IntelStage::Ramstage).then(|| crate::stack_audit::StackAudit {
            entry_symbol: "fstart_main".into(),
            budget: self.stage(role).stack,
            entry_overhead: 64,
            indirect: crate::stack_audit::IndirectControlFlow::AllowWithSlack {
                per_indirect_call: 1024,
            },
            panic_paths: crate::stack_audit::PanicPaths::TerminalSink { slack: 1024 },
        })
    }

    /// All of cache-as-RAM, of which the bootblock may own a part.
    pub fn car(&self) -> Span {
        match self.cache_as_ram {
            CacheAsRam::Native => self.bootblock.writable,
            CacheAsRam::Fsp { window, .. } => window,
        }
    }

    pub fn stage(&self, role: IntelStage) -> StageReservation {
        match role {
            IntelStage::Bootblock => self.bootblock,
            IntelStage::Postcar => self.postcar,
            IntelStage::Ramstage => self.ramstage,
        }
    }

    pub fn validate(&self) -> Result<(), String> {
        let ram_regions = [
            ("CAR", self.car()),
            ("postcar image", self.postcar.image),
            ("postcar writable", self.postcar.writable),
            ("ramstage image", self.ramstage.image),
            ("ramstage writable", self.ramstage.writable),
            ("low memory", self.low_memory),
            ("firmware store", self.store),
        ];
        let regions: Vec<_> = [("bootblock image", self.bootblock.image)]
            .into_iter()
            .chain(ram_regions)
            .collect();
        for (name, span) in regions.iter().copied().chain([
            ("flash", self.flash),
            ("firmware", self.firmware),
            ("bootstrap RAM", self.bootstrap_ram),
        ]) {
            let end = span.end().map_err(|e| format!("{name}: {e}"))?;
            if span.base % 4096 != 0 || span.size % 4096 != 0 || end > 0x1_0000_0000 {
                return Err(format!(
                    "{name}: expected page-aligned, below-4-GiB reservation"
                ));
            }
        }
        if self.flash.end()? != 0x1_0000_0000 || self.bootblock.image.end()? != self.flash.end()? {
            return Err("Intel reset image must end at the top of 32-bit flash mapping".into());
        }
        for span in [self.bootblock.image, self.firmware] {
            if !self.flash.contains(span.base, span.size) {
                return Err("bootblock/firmware exceeds flash".into());
            }
        }
        if self.firmware.end()? != self.flash.end()?
            || !self
                .firmware
                .contains(self.bootblock.image.base, self.bootblock.image.size)
        {
            return Err("BIOS mapping must contain the bootblock address window".into());
        }
        for (i, (name, span)) in regions.iter().enumerate() {
            for (other_name, other) in &regions[i + 1..] {
                if span.overlaps(*other) {
                    return Err(format!("{name} overlaps {other_name}"));
                }
            }
        }
        let cache = rom_cache_window(self.flash.size, self.car())?;
        for (name, span) in ram_regions {
            if span.overlaps(self.firmware) || span.overlaps(cache) {
                return Err(format!(
                    "{name} overlaps mapped BIOS or its ROM cache window"
                ));
            }
        }
        for stage in [self.bootblock, self.postcar, self.ramstage] {
            stage.validate()?;
        }
        for span in [
            self.postcar.load_window()?,
            self.ramstage.load_window()?,
            self.store,
        ] {
            if !self.bootstrap_ram.contains(span.base, span.size) {
                return Err("complete stage/store reservation exceeds bootstrap RAM".into());
            }
        }
        for span in [self.low_memory, self.car(), self.flash] {
            if self.bootstrap_ram.overlaps(span) {
                return Err("bootstrap RAM overlaps low-memory/CAR/flash exclusion".into());
            }
        }
        let car = self.car();
        if !car.contains(self.bootblock.writable.base, self.bootblock.writable.size) {
            return Err("bootblock data lies outside CAR".into());
        }
        if let CacheAsRam::Fsp { fsp_t, .. } = self.cache_as_ram
            && !self.firmware.contains(fsp_t, 1)
        {
            return Err("FSP-T lies outside the BIOS mapping".into());
        }
        if matches!(self.cache_as_ram, CacheAsRam::Native)
            && (!car.size.is_power_of_two() || !car.base.is_multiple_of(car.size))
        {
            return Err("CAR must be an aligned power-of-two reservation".into());
        }
        if !car.base.is_multiple_of(4096) || !car.size.is_multiple_of(4096) {
            return Err("CAR must be page-aligned".into());
        }
        if self.low_memory.base != 0 || self.low_memory.size < 0x100000 {
            return Err("low-memory exclusion must cover the handoff/trampoline ABI".into());
        }
        if self.bootblock.image.size <= 4096 {
            return Err("reset page leaves no bootblock code capacity".into());
        }
        if self.bootblock.heap != 0 {
            return Err("CAR flow has no allocator heap".into());
        }
        Ok(())
    }

    /// The same reset executable runs on all three layouts. Only the handoff
    /// record comes out of the bootblock's part of CAR, not FSP's scratch.
    pub fn prolog_body(&self, fit: bool) -> Result<X86PrologBody, String> {
        use fstart_core::prolog::{CAR_ALIAS, CAR_ALIAS_SIZE, CAR_HANDOFF_SIZE};
        self.validate()?;
        let ram = self.bootblock.writable;
        let prolog_ram = Span {
            base: ram.base,
            size: CAR_HANDOFF_SIZE,
        };
        let writable = Span {
            base: prolog_ram.end()?,
            size: ram
                .size
                .checked_sub(CAR_HANDOFF_SIZE)
                .ok_or("no CAR for the handoff")?,
        };
        let alias = Span {
            base: CAR_ALIAS,
            size: CAR_ALIAS_SIZE,
        };
        let stage = StageReservation {
            image: alias,
            writable,
            ..self.bootblock
        };
        stage.validate()?;
        let stack = stage.stack_span();
        // Two 64 KiB erase blocks for the three roots, reset path and FIT pointer.
        let size = fstart_core::prolog::CAR_PROLOG_SIZE;
        Ok(X86PrologBody {
            prolog: Span {
                base: self.flash.end()? - size,
                size,
            },
            prolog_ram,
            shape: X86BodyShape::XipAlias { alias },
            writable,
            heap: Span {
                base: stack.base,
                size: 0,
            },
            stack,
            boot_hart_id: 0,
            descriptor: self.describe(IntelStage::Bootblock, stage)?,
            car: Some(CarEntry {
                car: self.car(),
                setup: self.cache_as_ram,
                rom_cache: rom_cache_window(self.flash.size, self.car())?,
                fit,
            }),
        })
    }

    /// Emit current reservations and fixed-role bootstrap geometry. Consumers
    /// must intersect bootstrap bounds with trained RAM and authenticate bytes;
    /// the layout descriptor does not replace the authenticated bootstrap root.
    pub fn descriptor(&self, role: IntelStage) -> Result<EncodedLayout, String> {
        self.validate()?;
        self.describe(role, self.stage(role))
    }

    fn describe(&self, role: IntelStage, stage: StageReservation) -> Result<EncodedLayout, String> {
        let index = match role {
            IntelStage::Bootblock => 0,
            IntelStage::Postcar => 1,
            IntelStage::Ramstage => 2,
        };
        let mut regions = vec![
            stage.image.region(RegionKind::Image),
            stage.writable.region(RegionKind::Writable),
            stage.stack_span().region(RegionKind::Stack),
            self.flash.region(RegionKind::Flash),
            self.firmware.region(RegionKind::Firmware),
            self.low_memory.region(RegionKind::Reserved),
            self.bootstrap_ram.region(RegionKind::BootstrapRam),
            self.postcar
                .load_window()?
                .region(RegionKind::BootstrapPostcar),
            self.ramstage
                .load_window()?
                .region(RegionKind::BootstrapMainstage),
            self.store.region(RegionKind::FirmwareStore),
            // Stage loads never overwrite the store, used or not.
            self.store.region(RegionKind::Reserved),
        ];
        if let Some(heap) = stage.heap_span() {
            regions.push(heap.region(RegionKind::Heap));
        }
        EncodedLayout::encode(index, &regions).map_err(|e| e.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rom_cache_stops_above_car() {
        // A six-MiB gap leaves room for a single four-MiB MTRR.
        let car = Span {
            base: 0xff9f_0000,
            size: 0x10000,
        };
        assert_eq!(
            rom_cache_window(32 << 20, car).unwrap(),
            Span {
                base: 0xffc0_0000,
                size: 4 << 20
            }
        );
        assert!(
            rom_cache_window(
                3 << 20,
                Span {
                    base: 0xffff_0000,
                    size: 0x10000
                }
            )
            .is_err()
        );
    }
}
