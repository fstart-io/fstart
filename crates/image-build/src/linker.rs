use std::fmt::Write;

use crate::build_plan::BootImageFormat;

use fstart_core::board::MicrocodeConfig;
use fstart_core::memory::FlashLayout;
use fstart_core::stage::POSTCAR_STAGE_NAME;
use fstart_core::{
    BoardConfig, FirmwareImagePolicy, Platform, RegionKind, StageBuildConfig, StageLayout,
    effective_stage_load_addr,
};

/// RAM-loaded stage resolved for the common executor: linker text with the
/// platform-encoded layout descriptor plus the ELF expectations validated
/// after link. Family-free: any RAM-loaded stage (an SRAM SPL or a DRAM
/// mainstage) selects it with its own fixed window and descriptor regions.
/// XIP and x86 stages keep their own resolvers.
#[derive(Debug)]
pub struct ResolvedRamStage {
    pub linker_script: String,
    pub expectations: crate::elf::Expectations,
    /// Linked RAM window backing the flat-image capacity and the descriptor
    /// reservation.
    pub memory: crate::plan::Span,
}

/// Emit the legacy RAM layout for one stage with an embedded layout
/// descriptor, plus the expectations the common executor validates.
/// The descriptor section follows `.text` so its BYTE emission inherits
/// loaded read-only flags, mirroring the XIP layout contract.
pub fn resolved_ram_stage(
    config: &BoardConfig,
    stage_name: &str,
    descriptor: &crate::layout::EncodedLayout,
    boot_format: crate::build_plan::BootImageFormat,
) -> Result<ResolvedRamStage, String> {
    if config.platform.is_x86() {
        return Err("x86 stages keep their family resolver".into());
    }
    if config
        .memory
        .regions
        .iter()
        .any(|r| r.kind == RegionKind::Rom)
    {
        return Err("RAM-resolved stages cannot reserve XIP flash storage".into());
    }
    if let StageLayout::MultiStage(stages) = &config.stages
        && !stages.iter().any(|s| s.name.as_str() == stage_name)
    {
        return Err("unknown stage".into());
    }
    let linker_script =
        generate_linker_script_with_layout(config, Some(stage_name), Some(descriptor), boot_format);
    let (load_addr, _, _) = stage_memory_params(config, Some(stage_name));
    let (region_base, region_size) = ram_region_base_size(config, load_addr);
    let region_end = region_base
        .checked_add(region_size)
        .ok_or("RAM region overflows")?;
    if load_addr < region_base || load_addr >= region_end {
        return Err("stage load address is outside its RAM region".into());
    }
    let memory = crate::plan::Span {
        base: load_addr,
        size: region_end - load_addr,
    };
    let architecture = match config.platform {
        Platform::Armv7 | Platform::Armv5te => crate::elf::Architecture::Arm,
        Platform::Aarch64 => crate::elf::Architecture::Aarch64,
        Platform::Riscv64 => crate::elf::Architecture::Riscv64,
        _ => return Err("unsupported RAM stage ELF architecture".into()),
    };
    let elf64 = !config.platform.is_32bit();
    let expectations = crate::elf::Expectations {
        architecture,
        elf64,
        little_endian: true,
        stored: std::vec![memory],
        runtime: std::vec![memory],
        identity_mapping: true,
        // The eGON head jump and the normal entry both open their section
        // at the window origin.
        entry: Some(memory.base),
        copy: None,
        descriptor: Some(crate::elf::Descriptor {
            section: ".fstart.layout".into(),
            start_symbol: "_fstart_layout_start".into(),
            end_symbol: "_fstart_layout_end".into(),
            bytes: descriptor.as_bytes().to_vec(),
            reservation: memory,
        }),
        stored_flags: None,
        symbols: std::collections::BTreeMap::new(),
    };
    expectations.validate()?;
    Ok(ResolvedRamStage {
        linker_script,
        expectations,
        memory,
    })
}

/// Fixed XIP/copy geometry consumed by reusable linker and ELF helpers.
/// Platforms supply the already-validated reservations and descriptor bytes.
pub struct Xip {
    pub platform: Platform,
    pub boot_image_format: BootImageFormat,
    pub boot_hart_id: u32,
    pub image: crate::plan::Span,
    pub execution: Option<crate::plan::Span>,
    pub writable: crate::plan::Span,
    pub heap: crate::plan::Span,
    pub stack: crate::plan::Span,
    pub descriptor: crate::layout::EncodedLayout,
}

impl Xip {
    pub fn validate(&self) -> Result<(), String> {
        for range in [self.image, self.writable, self.heap, self.stack]
            .into_iter()
            .chain(self.execution)
        {
            range.end()?;
            crate::elf::address_extent(!self.platform.is_32bit(), range.base, range.size)?;
            if range.base % 16 != 0 || range.size % 16 != 0 {
                return Err("unaligned XIP reservation".into());
            }
        }
        if self.image.overlaps(self.writable)
            || self
                .execution
                .is_some_and(|r| r.overlaps(self.image) || r.overlaps(self.writable))
            || !self.writable.contains(self.heap.base, self.heap.size)
            || !self.writable.contains(self.stack.base, self.stack.size)
            || self.heap.base <= self.writable.base
            || self.heap.end()? != self.stack.base
            || self.stack.end()? != self.writable.end()?
        {
            return Err(
                "XIP code, writable, heap and stack reservations overlap or are inconsistent"
                    .into(),
            );
        }
        let elf64 = !self.platform.is_32bit();
        // The stack top is emitted as an ELF symbol, not merely a range end.
        crate::elf::address_extent(elf64, self.stack.end()?, 0)?;
        let descriptor = fstart_core::layout::Layout::parse(self.descriptor.as_bytes())
            .map_err(|e| e.to_string())?;
        for region in descriptor.regions() {
            crate::elf::address_extent(elf64, region.base, region.size)?;
        }
        Ok(())
    }
    pub fn code_reservation(&self) -> crate::plan::Span {
        self.execution.unwrap_or(self.image)
    }
    pub fn elf_expectations(&self) -> Result<crate::elf::Expectations, String> {
        use crate::elf::{Architecture, CopyMapping, Descriptor, Expectations};
        self.validate()?;
        let architecture = match self.platform {
            Platform::Armv7 | Platform::Armv5te => Architecture::Arm,
            Platform::Aarch64 => Architecture::Aarch64,
            Platform::Riscv64 => Architecture::Riscv64,
            _ => return Err("unsupported XIP ELF architecture".into()),
        };
        Ok(Expectations {
            architecture,
            elf64: !self.platform.is_32bit(),
            little_endian: true,
            stored: vec![self.image],
            runtime: vec![self.code_reservation(), self.writable],
            identity_mapping: false,
            entry: self.execution.map(|r| r.base),
            copy: self.execution.map(|execution| CopyMapping {
                storage: self.image,
                execution,
                end_symbol: "_binary_end".into(),
            }),
            descriptor: Some(Descriptor {
                section: ".fstart.layout".into(),
                start_symbol: "_fstart_layout_start".into(),
                end_symbol: "_fstart_layout_end".into(),
                bytes: self.descriptor.as_bytes().to_vec(),
                reservation: self.code_reservation(),
            }),
            stored_flags: None,
            symbols: [
                ("_stack_bottom".into(), self.stack.base),
                ("_stack_top".into(), self.stack.end()?),
            ]
            .into_iter()
            .chain((self.heap.size != 0).then(|| ("_FSTART_HEAP".into(), self.heap.base)))
            .collect(),
        })
    }
}

/// Emit inside SECTIONS, in the selected stage's initialized read-only load
/// region. The region name is linker-owned, not arbitrary board input. BYTE
/// emission preserves the wire format even on a big-endian target; it creates
/// real section contents independently of input-section garbage collection.
/// With LLD it must immediately follow a loaded read-only section: BYTE-only
/// sections inherit preceding flags, not the MEMORY region's attributes.
///
/// Not wired into legacy layouts: callers must first resolve fixed capacities.
pub fn layout_section(layout: &crate::layout::EncodedLayout, region: &str) -> String {
    let mut out =
        String::from("    .fstart.layout : ALIGN(8) {\n        _fstart_layout_start = .;\n");
    for byte in layout.as_bytes() {
        writeln!(out, "        BYTE({byte:#04x});").unwrap();
    }
    writeln!(out, "        _fstart_layout_end = .;\n    }} > {region}").unwrap();
    out
}

/// Fill a linker `template`: each `@KEY@` of `values` with its value in
/// hex and `@LAYOUT_SECTION@` with `layout`'s descriptor placed in
/// `region`. A placeholder left over is an error.
pub fn fill(
    template: &str,
    values: &[(&str, u64)],
    layout: &crate::layout::EncodedLayout,
    region: &str,
) -> Result<String, String> {
    let mut script = template.to_string();
    for (key, value) in values {
        script = script.replace(&format!("@{key}@"), &format!("{value:#x}"));
    }
    script = script.replace("@LAYOUT_SECTION@", &layout_section(layout, region));
    if script.contains('@') {
        return Err("unresolved linker template placeholder".into());
    }
    Ok(script)
}

/// Fixed-budget XIP placement. Image/BSS growth never moves the heap or stack.
pub fn resolved_xip(layout: &Xip) -> Result<String, String> {
    layout.validate()?;
    let platform = layout.platform;
    let mut out = format!(
        "OUTPUT_ARCH({})\nENTRY(_start)\n_boot_hart_id = {};\nMEMORY {{\n",
        platform.linker_arch(),
        layout.boot_hart_id
    );
    for (name, flags, base, size) in [
        ("ROM", "rx", layout.image.base, layout.image.size),
        (
            "RAM",
            "rw",
            layout.writable.base,
            layout.heap.base - layout.writable.base,
        ),
        ("HEAP", "rw", layout.heap.base, layout.heap.size),
        ("STACK", "rw", layout.stack.base, layout.stack.size),
    ] {
        writeln!(
            out,
            " {name} ({flags}) : ORIGIN = {base:#x}, LENGTH = {size:#x}"
        )
        .unwrap();
    }
    let code = if let Some(execution) = layout.execution {
        writeln!(
            out,
            " EXEC (rx) : ORIGIN = {:#x}, LENGTH = {:#x}",
            execution.base, execution.size
        )
        .unwrap();
        "EXEC AT > ROM"
    } else {
        "ROM"
    };
    out.push_str("}\nSECTIONS {\n");
    if layout.boot_image_format == crate::build_plan::BootImageFormat::AspeedSpi {
        if layout.execution.is_some() {
            return Err("ASPEED SPI images execute in place".into());
        }
        write_aspeed_head_section(&mut out);
    }
    write_text_section(&mut out, code, ".text.entry");
    // LLD's BYTE-only sections inherit flags from the preceding section.
    // Emit immediately after executable text, before potentially writable
    // keep anchors; MEMORY attributes alone do not clear SHF_WRITE.
    out.push_str(&layout_section(&layout.descriptor, code));
    write_anchor_section(&mut out, code, platform, layout.heap.size);
    write_rodata_section(&mut out, code);
    // Explicit placement prevents LLD's orphan sections from acquiring RAM
    // physical addresses in a relocated image.
    for section in [".fstart.keep", ".eh_frame_hdr", ".eh_frame"] {
        writeln!(out, " {section} : ALIGN(8) {{ *({section}) }} > {code}").unwrap();
    }
    out.push_str(" .data : ALIGN(16) { _data_start = .; *(.data .data.* .ldata .ldata.*) _data_end = .; } > RAM AT > ROM\n _data_load = LOADADDR(.data);\n");
    write_bss_section(&mut out, "RAM");
    write_page_tables_section(&mut out, "RAM", platform);
    write_heap(&mut out, layout.heap.size, "HEAP");
    write_stack(&mut out, layout.stack.size, "STACK");
    if layout.execution.is_some() {
        // The unchanged reset copier uses _binary_end - _start. Include the
        // initialized data's flash bytes in the RAM copy, not its final VMA.
        let stored_end = [".text", ".fstart.layout", ".fstart.anchor", ".rodata", ".fstart.keep", ".eh_frame_hdr", ".eh_frame", ".data"].iter().fold("ORIGIN(ROM)".to_owned(), |end, section| format!("MAX({end}, SIZEOF({section}) == 0 ? ORIGIN(ROM) : LOADADDR({section}) + SIZEOF({section}))"));
        writeln!(
            out,
            " _binary_end = ORIGIN(EXEC) + {stored_end} - ORIGIN(ROM);"
        )
        .unwrap();
        // The reset copier has already brought these initializers into RAM.
        // Keep the common entry and running-stage bounds in that same address space.
        out.push_str(" _data_load = ORIGIN(EXEC) + LOADADDR(.data) - ORIGIN(ROM);\n");
        out.push_str(" ASSERT(_binary_end <= ORIGIN(EXEC) + LENGTH(EXEC), \"relocated image exceeds execution capacity\")\n ASSERT(_page_tables_end <= ORIGIN(HEAP), \"page tables exceed writable capacity\")\n");
    }
    out.push_str(" ASSERT(_bss_end <= ORIGIN(HEAP), \"stage data/BSS exceed resolved capacity\")\n ASSERT(LOADADDR(.data) + SIZEOF(.data) <= ORIGIN(ROM) + LENGTH(ROM), \"stage image exceeds resolved capacity\")\n}\n");
    Ok(out)
}

/// Intel runtime reservations with compact initialized storage. The XIP image
/// sizes itself at the top of flash in one link; RAM heap/stack bounds stay fixed.
pub fn resolved_intel(
    layout: &crate::intel_plan::IntelReservations,
    role: crate::intel_plan::IntelStage,
    early_microcode: bool,
    platform: Platform,
    intel_fit: bool,
) -> Result<String, String> {
    use crate::intel_plan::IntelStage;
    layout.validate()?;
    let stage = layout.stage(role);
    let bootblock = matches!(role, IntelStage::Bootblock);
    let entry = match role {
        IntelStage::Bootblock => "_start",
        IntelStage::Postcar => "_start_postcar",
        IntelStage::Ramstage => "_start_ram",
    };
    let stack = stage.stack_span();
    let heap_base = stage.heap_span().map_or(stack.base, |heap| heap.base);
    let mut out = format!(
        "OUTPUT_ARCH({})\nENTRY({entry})\nMEMORY {{\n",
        platform.linker_arch()
    );
    for (name, flags, base, size) in [
        ("IMAGE", "rx", stage.image.base, stage.image.size),
        (
            "DATA",
            "rw",
            stage.writable.base,
            heap_base - stage.writable.base,
        ),
        ("HEAP", "rw", heap_base, stage.heap),
        ("STACK", "rw", stack.base, stack.size),
    ] {
        writeln!(
            out,
            " {name} ({flags}) : ORIGIN = {base:#x}, LENGTH = {size:#x}"
        )
        .unwrap();
    }
    out.push_str("}\nSECTIONS {\n");
    if bootblock {
        writeln!(out, " _bootblock_top = {:#x};", stage.image.end()? - 4096).unwrap();
        out.push_str(" _bootblock_program_size = SIZEOF(.text) + SIZEOF(.fstart.layout) + SIZEOF(.fstart.anchor) + SIZEOF(.rodata) + SIZEOF(.data.rel.ro) + SIZEOF(.fstart.keep) + SIZEOF(.got) + SIZEOF(.eh_frame_hdr) + SIZEOF(.eh_frame) + SIZEOF(.data);\n");
        out.push_str(
            " _bootblock_base = ((_bootblock_top - _bootblock_program_size) & ~0xfff) - 0x1000;\n",
        );
        out.push_str(" .text _bootblock_base : { _bootblock = .; _text_start = .; KEEP(*(.text.entry)) *(.text .text.* .ltext .ltext.*) _text_end = .; } > IMAGE\n");
    } else {
        write_text_section(&mut out, "IMAGE", entry_section(entry));
    }
    out.push_str(&layout_section(&layout.descriptor(role)?, "IMAGE"));
    out.push_str(" .fstart.anchor : ALIGN(16) { _fstart_anchor_early = .; *(.fstart.anchor) _fstart_early_microcode_enabled = .;\n");
    writeln!(out, " LONG({})", u8::from(bootblock && early_microcode)).unwrap();
    write_heap_size_constant(&mut out, platform, stage.heap);
    out.push_str(" } > IMAGE\n");
    write_rodata_section(&mut out, "IMAGE");
    // PIC code puts statics holding pointers in .data.rel.ro. The static
    // link resolves them, so they are read-only: keep them in the image,
    // not in the scarce CAR, where DRAM training can evict them.
    out.push_str(" .data.rel.ro : ALIGN(8) { *(.data.rel.ro .data.rel.ro.*) } > IMAGE\n");
    // PIC code uses a statically resolved GOT. Keep it in the image, not CAR.
    // i386 links always reserve a `.got.plt` header; fold it into `.got`.
    for (section, inputs) in [
        (".fstart.keep", "*(.fstart.keep)"),
        (".got", "*(.got) *(.got.plt)"),
        (".eh_frame_hdr", "*(.eh_frame_hdr)"),
        (".eh_frame", "*(.eh_frame)"),
    ] {
        writeln!(out, " {section} : ALIGN(8) {{ {inputs} }} > IMAGE").unwrap();
    }
    // RAM-resident initialized data is writable in place. BSS remains in the
    // separate runtime reservation, without turning that gap into media bytes.
    write_data_section(
        &mut out,
        if bootblock {
            "DATA AT > IMAGE"
        } else {
            "IMAGE"
        },
    );
    write_bss_section(&mut out, "DATA");
    write_heap(&mut out, stage.heap, "HEAP");
    write_stack(&mut out, stage.stack, "STACK");
    if bootblock {
        let end = stage.image.end()?;
        out.push_str(
            " ASSERT(_bootblock_base >= ORIGIN(IMAGE), \"bootblock exceeds firmware window\")\n",
        );
        writeln!(
            out,
            " _has_car = 1; _car_base = {:#x}; _car_size = {:#x}; _ecar_stack = _stack_top;",
            stage.writable.base, stage.writable.size
        )
        .unwrap();
        if platform == Platform::X86_64 {
            out.push_str(x86_entry_page_tables(true));
        }
        let cache = crate::intel_plan::rom_cache_window(layout.flash.size, stage.writable)?;
        writeln!(
            out,
            " _rom_mtrr_base = {:#x}; _rom_mtrr_mask = {:#x};",
            cache.base,
            !(cache.size - 1) & 0xffff_ffff
        )
        .unwrap();
        writeln!(
            out,
            " .x86boot {0:#x} : AT({0:#x}) {{ KEEP(*(.x86boot)) }} > IMAGE",
            end - 4096
        )
        .unwrap();
        // The CPU finds the FIT through the pointer 0x40 below 4 GiB; the
        // assembler fills it in once the FIT's place in the FFS is known.
        if intel_fit {
            if end != 0x1_0000_0000 {
                return Err("an Intel FIT needs the reset bank at the top of 4 GiB".into());
            }
            let pointer = crate::intel_fit::POINTER;
            writeln!(
                out,
                " .intel_fit_pointer {pointer:#x} : AT({pointer:#x}) {{ QUAD(0xffffffffffffffff) }} > IMAGE"
            )
            .unwrap();
            writeln!(
                out,
                " ASSERT(ADDR(.x86boot) + SIZEOF(.x86boot) <= {pointer:#x}, \"startup overlaps Intel FIT pointer\")"
            )
            .unwrap();
        }
        writeln!(
            out,
            " .reset {0:#x} : AT({0:#x}) {{ KEEP(*(.reset)) }} > IMAGE",
            end - 16
        )
        .unwrap();
        writeln!(out, " _binary_end = {end:#x};").unwrap();
        out.push_str(" ASSERT(LOADADDR(.data) + SIZEOF(.data) <= _bootblock_top, \"bootblock overlaps reset page\")\n");
    } else {
        write_x86_car_symbols(&mut out, platform, false);
    }
    out.push_str(" ASSERT(_bss_end <= ORIGIN(HEAP), \"data/BSS exceed fixed capacity\")\n}\n");
    Ok(out)
}

/// Intel A/B XIP RO linker script: top-aligned in `ro_image` with full-CAR
/// MTRR symbols (`_car_base`, `_car_size`) and writable CAR laid out as
/// `[STACK | DATA/BSS]` starting at `car.base + car_reserved_prefix` so the
/// stack sits immediately above the not-present guard page. `.ramcode` is
/// forbidden because Silvermont NEM raises `#UD` on CAR code execution.
pub fn resolved_intel_ab_ro(
    layout: &crate::intel_plan::IntelReservations,
    ro_image: crate::plan::Span,
    car_reserved_prefix: u64,
    stack: u64,
    descriptor: &crate::layout::EncodedLayout,
    platform: Platform,
    fit: bool,
) -> Result<String, String> {
    layout.validate()?;
    if platform != Platform::X86_64 {
        return Err("Intel XIP RO/A/B requires x86_64 long mode".into());
    }
    if car_reserved_prefix == 0 || !car_reserved_prefix.is_multiple_of(4096) {
        return Err("RO CAR reserved prefix must be non-zero and 4 KiB aligned".into());
    }
    let car = layout.bootblock.writable;
    let writable_base = car
        .base
        .checked_add(car_reserved_prefix)
        .ok_or("RO CAR prefix overflow")?;
    let writable_size = car
        .size
        .checked_sub(car_reserved_prefix)
        .ok_or("RO CAR prefix exceeds CAR size")?;
    if stack == 0 || !stack.is_multiple_of(16) || stack >= writable_size {
        return Err("RO CAR stack exceeds available writable CAR".into());
    }
    if ro_image.size <= 4096 || ro_image.end()? != layout.firmware.end()? {
        return Err("RO image must be top-aligned at end of BIOS firmware window".into());
    }
    if !layout.firmware.contains(ro_image.base, ro_image.size) {
        return Err("RO image exceeds BIOS firmware window".into());
    }
    let stack_base = writable_base;
    let data_base = writable_base + stack;
    let data_size = writable_size - stack;
    let end = ro_image.end()?;
    let mut out = format!(
        "OUTPUT_ARCH({})\nENTRY(_start)\nMEMORY {{\n",
        platform.linker_arch()
    );
    for (name, flags, base, size) in [
        ("IMAGE", "rx", ro_image.base, ro_image.size),
        ("STACK", "rw", stack_base, stack),
        ("DATA", "rw", data_base, data_size),
    ] {
        writeln!(
            out,
            " {name} ({flags}) : ORIGIN = {base:#x}, LENGTH = {size:#x}"
        )
        .unwrap();
    }
    out.push_str("}\nSECTIONS {\n");
    writeln!(out, " _bootblock_top = {:#x};", end - 4096).unwrap();
    out.push_str(" _bootblock_program_size = SIZEOF(.text) + SIZEOF(.fstart.layout) + SIZEOF(.fstart.anchor) + SIZEOF(.rodata) + SIZEOF(.data.rel.ro) + SIZEOF(.fstart.keep) + SIZEOF(.got) + SIZEOF(.eh_frame_hdr) + SIZEOF(.eh_frame) + SIZEOF(.ramcode) + SIZEOF(.data);\n");
    out.push_str(
        " _bootblock_base = ((_bootblock_top - _bootblock_program_size) & ~0xfff) - 0x1000;\n",
    );
    out.push_str(" .text _bootblock_base : { _bootblock = .; _text_start = .; KEEP(*(.text.entry)) *(.text .text.* .ltext .ltext.*) _text_end = .; } > IMAGE\n");
    out.push_str(&layout_section(descriptor, "IMAGE"));
    // RO carries FSTART_TRUST (patched by X86AbFlashAssembly), not an FSTART01
    // locator; disable pre-CAR early microcode loading.
    out.push_str(" .fstart.anchor : ALIGN(16) { _fstart_anchor_early = .; *(.fstart.anchor) _fstart_early_microcode_enabled = .;\n LONG(0)\n } > IMAGE\n");
    write_rodata_section(&mut out, "IMAGE");
    out.push_str(" .data.rel.ro : ALIGN(8) { *(.data.rel.ro .data.rel.ro.*) } > IMAGE\n");
    for (section, inputs) in [
        (".fstart.keep", "*(.fstart.keep)"),
        (".got", "*(.got) *(.got.plt)"),
        (".eh_frame_hdr", "*(.eh_frame_hdr)"),
        (".eh_frame", "*(.eh_frame)"),
    ] {
        writeln!(out, " {section} : ALIGN(8) {{ {inputs} }} > IMAGE").unwrap();
    }
    // Keep `.ramcode` explicitly empty: Silvermont NEM raises #UD on CAR execution.
    out.push_str(
        " .ramcode : ALIGN(16) { _data_start = .; KEEP(*(.ramcode .ramcode.*)) . = ALIGN(16); } > DATA AT > IMAGE =0x90909090\n",
    );
    out.push_str(
        " .data : ALIGN(16) { *(.data .data.* .ldata .ldata.*) _data_end = .; } > DATA AT > IMAGE\n",
    );
    out.push_str(" _data_load = LOADADDR(.ramcode);\n");
    out.push_str(" ASSERT(SIZEOF(.ramcode) == 0, \"Intel XIP A/B RO forbids .ramcode (Silvermont NEM raises #UD on CAR execution)\")\n");
    out.push_str(" ASSERT(LOADADDR(.data) - LOADADDR(.ramcode) == ADDR(.data) - ADDR(.ramcode), \".ramcode/.data LMA/VMA skew\")\n");
    write_bss_section(&mut out, "DATA");
    write_stack(&mut out, stack, "STACK");
    out.push_str(" ASSERT(_bootblock_base >= ORIGIN(IMAGE), \"RO image exceeds RO flash bank\")\n");
    // Full CAR MTRR covers both the reserved prefix (`XipAliasTables` +
    // `ActiveSlotHandoff` + guard page) and the writable CAR area.
    writeln!(
        out,
        " _has_car = 1; _car_base = {:#x}; _car_size = {:#x}; _ecar_stack = _stack_top;",
        car.base, car.size
    )
    .unwrap();
    out.push_str(x86_entry_page_tables(true));
    let cache = crate::intel_plan::rom_cache_window(layout.flash.size, car)?;
    writeln!(
        out,
        " _rom_mtrr_base = {:#x}; _rom_mtrr_mask = {:#x};",
        cache.base,
        !(cache.size - 1) & 0xffff_ffff
    )
    .unwrap();
    writeln!(
        out,
        " .x86boot {0:#x} : AT({0:#x}) {{ KEEP(*(.x86boot)) }} > IMAGE",
        end - 4096
    )
    .unwrap();
    if fit {
        if end != 0x1_0000_0000 {
            return Err("an Intel FIT needs the RO reset bank at the top of 4 GiB".into());
        }
        let pointer = crate::intel_fit::POINTER;
        writeln!(
            out,
            " .intel_fit_pointer {pointer:#x} : AT({pointer:#x}) {{ QUAD(0xffffffffffffffff) }} > IMAGE"
        )
        .unwrap();
        writeln!(
            out,
            " ASSERT(ADDR(.x86boot) + SIZEOF(.x86boot) <= {pointer:#x}, \"RO startup overlaps Intel FIT pointer\")"
        )
        .unwrap();
    }
    writeln!(
        out,
        " .reset {0:#x} : AT({0:#x}) {{ KEEP(*(.reset)) }} > IMAGE",
        end - 16
    )
    .unwrap();
    writeln!(out, " _binary_end = {end:#x};").unwrap();
    out.push_str(
        " ASSERT(LOADADDR(.data) + SIZEOF(.data) <= _bootblock_top, \"RO image overlaps reset page\")\n",
    );
    out.push_str(
        " ASSERT(_bss_end <= ORIGIN(DATA) + LENGTH(DATA), \"RO data/BSS exceed CAR capacity\")\n}\n",
    );
    Ok(out)
}

/// Intel A/B XIP `romstage` linker script: linked at a fixed virtual address
/// window (`image`, e.g. `0x1_0000_0000`, 2 MiB) aliased by RO over either
/// `RW_A` or `RW_B` via 4 KiB read-only PTEs. Writable CAR (`writable`) is
/// laid out as `[STACK | DATA/BSS]` immediately above the not-present guard
/// page so stack overflow faults instead of corrupting BSS. Entry is
/// `_start_romstage` at byte 0 of `image`.
pub fn resolved_intel_ab_romstage(
    image: crate::plan::Span,
    writable: crate::plan::Span,
    stack: u64,
    descriptor: &crate::layout::EncodedLayout,
    platform: Platform,
) -> Result<String, String> {
    if platform != Platform::X86_64 {
        return Err("Intel XIP romstage requires x86_64 long mode".into());
    }
    image.end()?;
    writable.end()?;
    if !(0x1_0000_0000..0x80_0000_0000).contains(&image.base)
        || !image.base.is_multiple_of(0x20_0000)
        || image.size == 0
        || image.size > 0x20_0000
    {
        return Err(
            "XIP romstage window must be in 4 GiB..512 GiB, 2 MiB aligned, and <= 2 MiB".into(),
        );
    }
    if stack == 0 || !stack.is_multiple_of(16) || stack >= writable.size {
        return Err("XIP romstage CAR stack exceeds writable CAR".into());
    }
    let stack_base = writable.base;
    let data_base = writable.base + stack;
    let data_size = writable.size - stack;
    let mut out = format!(
        "OUTPUT_ARCH({})\nENTRY(_start_romstage)\nMEMORY {{\n",
        platform.linker_arch()
    );
    for (name, flags, base, size) in [
        ("IMAGE", "rx", image.base, image.size),
        ("STACK", "rw", stack_base, stack),
        ("DATA", "rw", data_base, data_size),
    ] {
        writeln!(
            out,
            " {name} ({flags}) : ORIGIN = {base:#x}, LENGTH = {size:#x}"
        )
        .unwrap();
    }
    out.push_str("}\nSECTIONS {\n");
    // XIP romstage is entered directly in 64-bit long mode at `_start_romstage`
    // above 4 GiB; discard unused 32-bit transition stubs BEFORE `.text.*`
    // matches them so their R_X86_64_32 relocations are never evaluated.
    out.push_str(
        " /DISCARD/ : { *(.text.asm._setup_rom_page_tables) *(.text.asm._setup_ram_page_tables) *(.text.asm._after_page_tables) *(.rodata.fstart_rom_page_tables) *(.bss.fstart_ram_page_tables) }\n",
    );
    write_text_section(&mut out, "IMAGE", entry_section("_start_romstage"));
    out.push_str(&layout_section(descriptor, "IMAGE"));
    out.push_str(" .fstart.anchor : ALIGN(16) { _fstart_anchor_early = .; *(.fstart.anchor) _fstart_early_microcode_enabled = .;\n LONG(0)\n } > IMAGE\n");
    write_rodata_section(&mut out, "IMAGE");
    out.push_str(" .data.rel.ro : ALIGN(8) { *(.data.rel.ro .data.rel.ro.*) } > IMAGE\n");
    for (section, inputs) in [
        (".fstart.keep", "*(.fstart.keep)"),
        (".got", "*(.got) *(.got.plt)"),
        (".eh_frame_hdr", "*(.eh_frame_hdr)"),
        (".eh_frame", "*(.eh_frame)"),
    ] {
        writeln!(out, " {section} : ALIGN(8) {{ {inputs} }} > IMAGE").unwrap();
    }
    write_data_section(&mut out, "DATA AT > IMAGE");
    write_bss_section(&mut out, "DATA");
    write_stack(&mut out, stack, "STACK");
    write_x86_car_symbols(&mut out, platform, false);
    out.push_str(" ASSERT(LOADADDR(.data) + SIZEOF(.data) <= ORIGIN(IMAGE) + LENGTH(IMAGE), \"romstage exceeds XIP alias window\")\n");
    out.push_str(
        " ASSERT(_bss_end <= ORIGIN(DATA) + LENGTH(DATA), \"romstage data/BSS exceed CAR capacity\")\n}\n",
    );
    Ok(out)
}

/// Load/stack/heap selection shared by the legacy script emitter and the
/// resolved RAM constructor.
fn stage_memory_params(config: &BoardConfig, stage_name: Option<&str>) -> (u64, u64, u64) {
    match (&config.stages, stage_name) {
        (StageLayout::Monolithic(mono), _) => (
            mono.load_addr,
            mono.stack_size as u64,
            u64::from(mono.heap_size.unwrap_or(0)),
        ),
        (StageLayout::MultiStage(stages), Some(name)) => {
            if let Some((index, stage)) = stages
                .iter()
                .enumerate()
                .find(|(_, s)| s.name.as_str() == name)
            {
                (
                    effective_stage_load_addr(config, index, stage),
                    stage.stack_size as u64,
                    u64::from(stage.heap_size.unwrap_or(0)),
                )
            } else {
                (0x8000_0000, 0x10000, 0)
            }
        }
        _ => (0x8000_0000, 0x10000, 0),
    }
}

/// RAM region lookup shared by the legacy script emitter and the resolved
/// RAM constructor: the region containing the load address, else the first
/// RAM region, else any containing region.
fn ram_region_base_size(config: &BoardConfig, load_addr: u64) -> (u64, u64) {
    config
        .memory
        .regions
        .iter()
        .find(|r| r.kind == RegionKind::Ram && load_addr >= r.base && load_addr < r.base + r.size)
        .or_else(|| {
            config
                .memory
                .regions
                .iter()
                .find(|r| r.kind == RegionKind::Ram)
        })
        .or_else(|| {
            config
                .memory
                .regions
                .iter()
                .find(|r| load_addr >= r.base && load_addr < r.base + r.size)
        })
        .map(|r| (r.base, r.size))
        .unwrap_or((0x8000_0000, 0x0800_0000))
}

pub fn generate_linker_script(
    config: &BoardConfig,
    stage_name: Option<&str>,
    boot_format: crate::build_plan::BootImageFormat,
) -> String {
    generate_linker_script_with_layout(config, stage_name, None, boot_format)
}

/// Legacy RAM layout plus an optional embedded layout descriptor selected
/// by migrated RAM-loaded stages. `None` preserves the legacy bytes
/// exactly; existing callers are unaffected.
pub fn generate_linker_script_with_layout(
    config: &BoardConfig,
    stage_name: Option<&str>,
    layout: Option<&crate::layout::EncodedLayout>,
    boot_format: crate::build_plan::BootImageFormat,
) -> String {
    let mut out = String::new();

    let arch = config.platform.linker_arch();

    let (load_addr, stack_size, heap_size) = stage_memory_params(config, stage_name);
    let data_addr = match (&config.stages, stage_name) {
        (StageLayout::Monolithic(mono), _) => mono.data_addr,
        (StageLayout::MultiStage(stages), Some(name)) => stages
            .iter()
            .find(|s| s.name.as_str() == name)
            .and_then(|stage| stage.data_addr),
        _ => None,
    };

    let rom_region =
        config.memory.regions.iter().find(|r| {
            r.kind == RegionKind::Rom && load_addr >= r.base && load_addr < r.base + r.size
        });

    let car_config = if rom_region.is_some() {
        config.memory.car.as_ref().map(|c| (c.base, c.size))
    } else {
        None
    };

    let (ram_origin, ram_length) = if let Some((car_base, car_size)) = car_config {
        (car_base, car_size)
    } else {
        ram_region_base_size(config, load_addr)
    };

    let is_first_stage = match (&config.stages, stage_name) {
        (StageLayout::Monolithic(_), _) => true,
        (StageLayout::MultiStage(stages), Some(name)) => {
            stages.first().is_some_and(|s| s.name.as_str() == name)
        }
        (StageLayout::MultiStage(_), None) => true,
    };
    let needs_egon_header = is_first_stage
        && matches!(
            boot_format,
            crate::build_plan::BootImageFormat::AllwinnerEgon
        );

    let has_x86_car = config.platform.is_x86() && config.memory.car.is_some() && is_first_stage;

    writeln!(
        out,
        "/* Auto-generated linker script for board: {} */\n",
        config.name
    )
    .unwrap();
    writeln!(out, "OUTPUT_ARCH({arch})").unwrap();

    let entry = if needs_egon_header {
        "_head_jump"
    } else if config.platform.is_x86() && !is_first_stage {
        // Intel Cut-B postcar runs its CAR-teardown entry; every other
        // non-first x86_64 stage enters with caching already on.
        if stage_name == Some(POSTCAR_STAGE_NAME) {
            "_start_postcar"
        } else {
            "_start_ram"
        }
    } else {
        "_start"
    };
    writeln!(out, "ENTRY({entry})\n").unwrap();

    writeln!(out, "_boot_hart_id = {};", config.boot_hart_id).unwrap();

    if let Some(rom) = rom_region {
        let (x86_rom_mtrr_base, x86_rom_mtrr_size) = if config.platform.is_x86() {
            match &config.memory.flash_layout {
                Some(FlashLayout::IntelIfd(layout)) => (layout.base(), u64::from(layout.size())),
                Some(FlashLayout::X86Legacy(layout)) => (layout.base(), u64::from(layout.size())),
                None => config
                    .memory
                    .firmware_window()
                    .unwrap_or((rom.base, rom.size)),
            }
        } else {
            (rom.base, rom.size)
        };
        let (x86_rom_mtrr_base, x86_rom_mtrr_size) =
            if let Some((base, size)) = car_config.filter(|_| config.platform.is_x86()) {
                let cache = crate::intel_plan::rom_cache_window(
                    x86_rom_mtrr_size,
                    crate::plan::Span { base, size },
                )
                .expect("invalid x86 CAR/ROM geometry");
                (cache.base, cache.size)
            } else {
                (x86_rom_mtrr_base, x86_rom_mtrr_size)
            };
        generate_xip_layout(
            &mut out,
            rom.base,
            rom.size,
            ram_origin,
            ram_length,
            stack_size,
            heap_size,
            data_addr,
            needs_egon_header,
            is_first_stage,
            config.platform,
            car_config,
            x86_rom_mtrr_base,
            x86_rom_mtrr_size,
            x86_early_microcode_enabled(config),
        );
    } else {
        let region_end = ram_origin + ram_length;
        let effective_origin = load_addr;
        let effective_length = region_end - effective_origin;

        let bss_origin =
            stage_memory_mapped_boot_media(config, stage_name).and_then(|(base, size)| {
                if base != load_addr || size == 0 {
                    return None;
                }
                let bss_addr = base.checked_add(size)?;
                if bss_addr < effective_origin || bss_addr >= effective_origin + effective_length {
                    panic!(
                        "firmware image window ({base:#x}, {size:#x}) ends at {bss_addr:#x}, \
                         outside RAM region [{effective_origin:#x}..{:#x}]",
                        effective_origin + effective_length
                    );
                }
                Some(bss_addr)
            });
        generate_ram_layout(
            &mut out,
            effective_origin,
            effective_length,
            stack_size,
            heap_size,
            bss_origin,
            needs_egon_header,
            entry_section(entry),
            config.platform,
            has_x86_car,
            layout,
        );
    }

    out
}

fn stage_memory_mapped_boot_media(
    config: &BoardConfig,
    stage_name: Option<&str>,
) -> Option<(u64, u64)> {
    stage_build(config, stage_name)?.firmware_image.as_ref()?;
    config
        .memory
        .firmware_window()
        .or(match config.build.firmware_image {
            FirmwareImagePolicy::MemoryMapped { cpu_base, size } => Some((cpu_base, size)),
            FirmwareImagePolicy::Auto | FirmwareImagePolicy::None => None,
        })
}

fn stage_build<'a>(
    config: &'a BoardConfig,
    stage_name: Option<&str>,
) -> Option<&'a StageBuildConfig> {
    match (&config.stages, stage_name) {
        (StageLayout::Monolithic(mono), _) => Some(&mono.build),
        (StageLayout::MultiStage(stages), Some(name)) => stages
            .iter()
            .find(|stage| stage.name.as_str() == name)
            .map(|stage| &stage.build),
        (StageLayout::MultiStage(stages), None) => stages.first().map(|stage| &stage.build),
    }
}

fn x86_early_microcode_enabled(config: &BoardConfig) -> bool {
    match &config.microcode {
        Some(MicrocodeConfig::Intel(intel)) => intel.early,
        Some(MicrocodeConfig::Amd(_)) | None => false,
    }
}

/// The entry page tables of an x86_64 stage starting at the reset vector:
/// prebuilt ROM tables for CAR bootblocks, tables built in BSS otherwise
/// (`fstart_arch` `long_mode`). The reset path jumps to
/// `_setup_page_tables`; the other routine and its tables are dropped.
pub fn x86_entry_page_tables(car: bool) -> &'static str {
    if car {
        "    _setup_page_tables = _setup_rom_page_tables;\n"
    } else {
        "    _setup_page_tables = _setup_ram_page_tables;\n"
    }
}

fn write_x86_car_symbols(out: &mut String, platform: Platform, has_x86_car: bool) {
    if !platform.is_x86() {
        return;
    }
    writeln!(out).unwrap();
    writeln!(out, "    /* x86 CAR/postcar symbols */").unwrap();
    writeln!(out, "    _has_car = {};", if has_x86_car { 1 } else { 0 }).unwrap();
    writeln!(out, "    _car_base = 0;").unwrap();
    writeln!(out, "    _car_size = 0;").unwrap();
    writeln!(out, "    _ecar_stack = _stack_top;").unwrap();
    writeln!(out, "    _rom_mtrr_base = 0;").unwrap();
    writeln!(out, "    _rom_mtrr_mask = 0;").unwrap();
}

#[allow(clippy::too_many_arguments)]
fn generate_xip_layout(
    out: &mut String,
    rom_origin: u64,
    rom_length: u64,
    ram_origin: u64,
    ram_length: u64,
    stack_size: u64,
    heap_size: u64,
    data_addr: Option<u64>,
    needs_egon_header: bool,
    is_first_stage: bool,
    platform: Platform,
    car_config: Option<(u64, u64)>,
    x86_rom_mtrr_base: u64,
    x86_rom_mtrr_size: u64,
    x86_early_microcode_enabled: bool,
) {
    let rw_origin = data_addr.unwrap_or(ram_origin);
    let rw_length = ram_length - (rw_origin - ram_origin);

    let xip_stack_region = if car_config.is_some() {
        if stack_size >= rw_length {
            panic!(
                "stack_size ({stack_size:#x}) does not fit in writable XIP region \
                 [{rw_origin:#x}..{:#x}]",
                rw_origin + rw_length
            );
        }
        let stack_origin = rw_origin + rw_length - stack_size;
        Some((stack_origin, stack_size, rw_length - stack_size))
    } else {
        None
    };

    writeln!(out, "MEMORY\n{{").unwrap();
    writeln!(
        out,
        "    ROM (rx)  : ORIGIN = {rom_origin:#x}, LENGTH = {rom_length:#x}"
    )
    .unwrap();
    let ram_decl_length = xip_stack_region
        .map(|(_, _, data_length)| data_length)
        .unwrap_or(rw_length);
    writeln!(
        out,
        "    RAM (rwx) : ORIGIN = {rw_origin:#x}, LENGTH = {ram_decl_length:#x}"
    )
    .unwrap();
    if let Some((stack_origin, stack_length, _)) = xip_stack_region {
        writeln!(
            out,
            "    STACK (rw) : ORIGIN = {stack_origin:#x}, LENGTH = {stack_length:#x}"
        )
        .unwrap();
    }
    writeln!(out, "}}\n").unwrap();

    writeln!(out, "SECTIONS\n{{").unwrap();

    let x86_top_aligned_bootblock = platform.is_x86() && is_first_stage;
    if x86_top_aligned_bootblock {
        let bootblock_top = rom_origin + rom_length - 0x1000;
        writeln!(
            out,
            "    /* x86 bootblock: place the C environment at the top of ROM. */"
        )
        .unwrap();
        writeln!(out, "    _bootblock_top = {bootblock_top:#x};").unwrap();
        writeln!(out, "    _bootblock_program_size = SIZEOF(.text) + SIZEOF(.fstart.anchor) + SIZEOF(.rodata) + SIZEOF(.data);").unwrap();
        writeln!(out, "    _bootblock_base = ((_bootblock_top - _bootblock_program_size) & ~0xfff) - 0x1000;\n").unwrap();
    }

    if needs_egon_header {
        writeln!(out, "    .head : {{").unwrap();
        writeln!(out, "        KEEP(*(.head.text))").unwrap();
        writeln!(out, "        KEEP(*(.head.egon))").unwrap();
        writeln!(out, "    }} > ROM\n").unwrap();
    }

    if x86_top_aligned_bootblock {
        writeln!(out, "    .text _bootblock_base : {{").unwrap();
        writeln!(out, "        _bootblock = .;").unwrap();
    } else {
        writeln!(out, "    .text : {{").unwrap();
    }
    writeln!(out, "        _text_start = .;").unwrap();
    writeln!(out, "        KEEP(*(.text.entry))").unwrap();
    writeln!(out, "        *(.text .text.* .ltext .ltext.*)").unwrap();
    writeln!(out, "        _text_end = .;").unwrap();
    writeln!(out, "    }} > ROM\n").unwrap();

    writeln!(out, "    .fstart.anchor : ALIGN(16) {{").unwrap();
    if platform.is_x86() {
        writeln!(out, "        _fstart_anchor_early = .;").unwrap();
    }
    writeln!(out, "        *(.fstart.anchor)").unwrap();
    if platform.is_x86() {
        writeln!(out, "        _fstart_early_microcode_enabled = .;").unwrap();
        writeln!(
            out,
            "        LONG({})",
            u8::from(x86_early_microcode_enabled)
        )
        .unwrap();
    }
    write_heap_size_constant(out, platform, heap_size);
    writeln!(out, "    }} > ROM\n").unwrap();

    writeln!(out, "    .rodata : ALIGN(16) {{").unwrap();
    writeln!(out, "        _rodata_start = .;").unwrap();
    writeln!(out, "        *(.eh_frame_hdr .eh_frame)").unwrap();
    writeln!(out, "        *(.rodata .rodata.* .lrodata .lrodata.*)").unwrap();
    writeln!(out, "    }} > ROM\n").unwrap();

    writeln!(out, "    .data : ALIGN(16) {{").unwrap();
    writeln!(out, "        _data_start = .;").unwrap();
    writeln!(out, "        *(.data .data.* .ldata .ldata.*)").unwrap();
    writeln!(out, "        _data_end = .;").unwrap();
    writeln!(out, "    }} > RAM AT > ROM").unwrap();
    writeln!(out, "    _data_load = LOADADDR(.data);\n").unwrap();

    writeln!(out, "    .bss (NOLOAD) : ALIGN(16) {{").unwrap();
    writeln!(out, "        _bss_start = .;").unwrap();
    writeln!(out, "        *(.bss .bss.* .lbss .lbss.*)").unwrap();
    writeln!(out, "        *(COMMON)").unwrap();
    writeln!(out, "        _bss_end = .;").unwrap();
    writeln!(out, "    }} > RAM\n").unwrap();

    write_page_tables_section(out, "RAM", platform);

    write_heap(out, heap_size, "RAM");

    let stack_region = if xip_stack_region.is_some() {
        "STACK"
    } else {
        "RAM"
    };
    write_stack(out, stack_size, stack_region);

    if let Some((car_base, car_size)) = car_config {
        writeln!(out).unwrap();
        writeln!(out, "    /* Cache-as-RAM symbols for car.rs */").unwrap();
        writeln!(out, "    _car_base = {car_base:#x};").unwrap();
        writeln!(out, "    _car_size = {car_size:#x};").unwrap();
        writeln!(out, "    _ecar_stack = _stack_top;").unwrap();
        writeln!(out, "    _rom_mtrr_base = {x86_rom_mtrr_base:#x};").unwrap();
        let rom_mask = !(x86_rom_mtrr_size - 1) & 0xFFFF_FFFF;
        writeln!(out, "    _rom_mtrr_mask = {rom_mask:#x};").unwrap();
        writeln!(out, "    _has_car = 1;").unwrap();
        if is_first_stage && platform == Platform::X86_64 {
            out.push_str(x86_entry_page_tables(true));
        }
    } else {
        writeln!(out).unwrap();
        writeln!(out, "    /* x86 CAR/postcar symbols (CAR disabled) */").unwrap();
        writeln!(out, "    _has_car = 0;").unwrap();
        writeln!(out, "    _car_base = 0;").unwrap();
        writeln!(out, "    _car_size = 0;").unwrap();
        writeln!(out, "    _ecar_stack = _stack_top;").unwrap();
        writeln!(out, "    _rom_mtrr_base = 0;").unwrap();
        writeln!(out, "    _rom_mtrr_mask = 0;").unwrap();
        if is_first_stage && platform == Platform::X86_64 {
            out.push_str(x86_entry_page_tables(false));
        }
    }

    if platform.is_x86() && is_first_stage {
        let boot_block_addr = rom_origin + rom_length - 0x1000; // last 4K
        let reset_addr = rom_origin + rom_length - 16;
        writeln!(out).unwrap();
        writeln!(
            out,
            "    /* x86: 16-bit/32-bit/64-bit entry code + reset vector */"
        )
        .unwrap();
        writeln!(
            out,
            "    .x86boot {boot_block_addr:#x} : AT({boot_block_addr:#x}) {{"
        )
        .unwrap();
        writeln!(out, "        KEEP(*(.x86boot))").unwrap();
        writeln!(out, "    }} > ROM").unwrap();
        writeln!(out).unwrap();
        writeln!(out, "    .reset {reset_addr:#x} : AT({reset_addr:#x}) {{").unwrap();
        writeln!(out, "        KEEP(*(.reset))").unwrap();
        writeln!(out, "    }} > ROM").unwrap();
        writeln!(out).unwrap();
        writeln!(out, "    _binary_end = .;").unwrap();
        writeln!(
            out,
            "    ASSERT(_bootblock >= ORIGIN(ROM), \"x86 bootblock does not fit in ROM\")"
        )
        .unwrap();
        writeln!(out, "    ASSERT(_data_load + SIZEOF(.data) <= _bootblock_top, \"x86 bootblock overlaps reset entry area\")")
            .unwrap();
    }

    writeln!(out, "}}").unwrap();
}

#[allow(clippy::too_many_arguments)]
fn generate_ram_layout(
    out: &mut String,
    ram_origin: u64,
    ram_length: u64,
    stack_size: u64,
    heap_size: u64,
    bss_origin: Option<u64>,
    needs_egon_header: bool,
    entry_section: &str,
    platform: Platform,
    has_x86_car: bool,
    layout: Option<&crate::layout::EncodedLayout>,
) {
    if let Some(bss_addr) = bss_origin {
        let code_length = bss_addr - ram_origin;
        let rw_length = ram_length - code_length;

        writeln!(out, "MEMORY\n{{").unwrap();
        writeln!(
            out,
            "    CODE  (rwx) : ORIGIN = {ram_origin:#x}, LENGTH = {code_length:#x}"
        )
        .unwrap();
        writeln!(
            out,
            "    RWDATA (rwx) : ORIGIN = {bss_addr:#x}, LENGTH = {rw_length:#x}"
        )
        .unwrap();
        writeln!(out, "}}\n").unwrap();

        writeln!(out, "SECTIONS\n{{").unwrap();
        if needs_egon_header {
            write_allwinner_egon_section(out, "CODE");
        } else {
            write_discard_egon_header(out);
        }
        write_text_section(out, "CODE", entry_section);
        if let Some(descriptor) = layout {
            out.push_str(&layout_section(descriptor, "CODE"));
        }
        write_anchor_section(out, "CODE", platform, heap_size);
        write_rodata_section(out, "CODE");
        write_data_section(out, "CODE");
        write_bss_section(out, "RWDATA");
        write_page_tables_section(out, "RWDATA", platform);
        write_heap(out, heap_size, "RWDATA");
        write_stack(out, stack_size, "RWDATA");
        write_x86_car_symbols(out, platform, has_x86_car);
        writeln!(out, "}}").unwrap();
    } else {
        writeln!(out, "MEMORY\n{{").unwrap();
        writeln!(
            out,
            "    RAM (rwx) : ORIGIN = {ram_origin:#x}, LENGTH = {ram_length:#x}"
        )
        .unwrap();
        writeln!(out, "}}\n").unwrap();

        writeln!(out, "SECTIONS\n{{").unwrap();
        if needs_egon_header {
            write_allwinner_egon_section(out, "RAM");
        } else {
            write_discard_egon_header(out);
        }
        write_text_section(out, "RAM", entry_section);
        if let Some(descriptor) = layout {
            out.push_str(&layout_section(descriptor, "RAM"));
        }
        write_anchor_section(out, "RAM", platform, heap_size);
        write_rodata_section(out, "RAM");
        write_data_section(out, "RAM");
        write_bss_section(out, "RAM");
        write_page_tables_section(out, "RAM", platform);
        write_heap(out, heap_size, "RAM");
        write_stack(out, stack_size, "RAM");
        write_x86_car_symbols(out, platform, has_x86_car);
        writeln!(out, "}}").unwrap();
    }
}

/// The input section holding the code at `entry`, kept first in `.text`.
/// The x86 arch crate puts each later-stage entry in its own section, so a
/// stage keeps only its own and the linker drops the rest.
fn entry_section(entry: &str) -> &'static str {
    match entry {
        "_start_postcar" => ".text.entry.postcar",
        "_start_ram" => ".text.entry.ram",
        "_start_romstage" => ".text.entry.romstage",
        _ => ".text.entry",
    }
}

fn write_text_section(out: &mut String, region: &str, entry_section: &str) {
    writeln!(out, "    .text : {{").unwrap();
    writeln!(out, "        _text_start = .;").unwrap();
    writeln!(out, "        KEEP(*({entry_section}))").unwrap();
    writeln!(out, "        *(.text .text.* .ltext .ltext.*)").unwrap();
    writeln!(out, "        KEEP(*(.vectors .vectors.*))").unwrap();
    writeln!(out, "        _text_end = .;").unwrap();
    writeln!(out, "    }} > {region}\n").unwrap();
}

fn write_anchor_section(out: &mut String, region: &str, platform: Platform, heap_size: u64) {
    writeln!(out, "    .fstart.anchor : ALIGN(8) {{").unwrap();
    if platform.is_x86() {
        writeln!(out, "        _fstart_anchor_early = .;").unwrap();
    }
    writeln!(out, "        *(.fstart.anchor)").unwrap();
    if platform.is_x86() {
        writeln!(out, "        _fstart_early_microcode_enabled = .;").unwrap();
        writeln!(out, "        LONG(0)").unwrap();
    }
    write_heap_size_constant(out, platform, heap_size);
    writeln!(out, "    }} > {region}\n").unwrap();
}

fn write_heap_size_constant(out: &mut String, platform: Platform, heap_size: u64) {
    if heap_size == 0 {
        return;
    }
    let word = if platform.is_32bit() { "LONG" } else { "QUAD" };
    writeln!(out, "        . = ALIGN(8);").unwrap();
    writeln!(out, "        _FSTART_HEAP_SIZE = .;").unwrap();
    writeln!(out, "        {word}({heap_size:#x})").unwrap();
}

fn write_heap(out: &mut String, heap_size: u64, region: &str) {
    // No heap symbols without a heap: a stage that selects the allocator
    // anyway fails to link.
    if heap_size == 0 {
        return;
    }
    writeln!(out, "    .fstart.heap (NOLOAD) : ALIGN(16) {{").unwrap();
    writeln!(out, "        _FSTART_HEAP = .;").unwrap();
    writeln!(out, "        . = . + {heap_size:#x};").unwrap();
    writeln!(out, "    }} > {region}\n").unwrap();
}

fn write_rodata_section(out: &mut String, region: &str) {
    writeln!(out, "    .rodata : ALIGN(8) {{").unwrap();
    writeln!(out, "        _rodata_start = .;").unwrap();
    // The bootstrap pin stays only where the initial stage reads it.
    writeln!(out, "        *(.fstart.bootstrap_pin)").unwrap();
    writeln!(out, "        *(.rodata .rodata.* .lrodata .lrodata.*)").unwrap();
    writeln!(out, "    }} > {region}\n").unwrap();
}

fn write_data_section(out: &mut String, region: &str) {
    writeln!(out, "    .data : ALIGN(8) {{").unwrap();
    writeln!(out, "        _data_start = .;").unwrap();
    writeln!(out, "        *(.data .data.* .ldata .ldata.*)").unwrap();
    writeln!(out, "        _data_end = .;").unwrap();
    writeln!(out, "    }} > {region}").unwrap();
    writeln!(out, "    _data_load = LOADADDR(.data);\n").unwrap();
}

fn write_page_tables_section(out: &mut String, region: &str, platform: Platform) {
    if platform != Platform::Aarch64 {
        return;
    }
    writeln!(out, "    .page_tables (NOLOAD) : ALIGN(4096) {{").unwrap();
    writeln!(out, "        _page_tables_start = .;").unwrap();
    writeln!(out, "        KEEP(*(.page_tables))").unwrap();
    writeln!(out, "        _page_tables_end = .;").unwrap();
    writeln!(out, "    }} > {region}\n").unwrap();
}

fn write_bss_section(out: &mut String, region: &str) {
    writeln!(out, "    .bss (NOLOAD) : ALIGN(8) {{").unwrap();
    writeln!(out, "        _bss_start = .;").unwrap();
    writeln!(out, "        *(.bss .bss.* .lbss .lbss.*)").unwrap();
    writeln!(out, "        *(COMMON)").unwrap();
    writeln!(out, "        _bss_end = .;").unwrap();
    writeln!(out, "    }} > {region}\n").unwrap();
}

/// The eGON branch and header belong to the boot ROM's image only; a later
/// stage linking the same platform crate drops them (the header is
/// `#[used]`, so nothing else would).
fn write_discard_egon_header(out: &mut String) {
    writeln!(out, "    /DISCARD/ : {{ *(.head.text) *(.head.egon) }}\n").unwrap();
}

/// The vector table and strap block must open the flash image: the CPU
/// fetches its reset vector from 0 and the SoC scans for the strap block in
/// the first 8 KiB.
fn write_aspeed_head_section(out: &mut String) {
    writeln!(out, "    .head : {{ KEEP(*(.head.aspeed)) }} > ROM").unwrap();
    writeln!(
        out,
        "    ASSERT(ADDR(.head) == ORIGIN(ROM) && SIZEOF(.head) > 0x40, \"ASPEED head must open the image\")\n"
    )
    .unwrap();
}

fn write_allwinner_egon_section(out: &mut String, region: &str) {
    writeln!(out, "    .head : {{").unwrap();
    writeln!(out, "        KEEP(*(.head.text))").unwrap();
    writeln!(out, "        KEEP(*(.head.egon))").unwrap();
    writeln!(out, "    }} > {region}\n").unwrap();
}

fn write_stack(out: &mut String, stack_size: u64, region: &str) {
    writeln!(out, "    .stack (NOLOAD) : ALIGN(16) {{").unwrap();
    writeln!(out, "        _stack_bottom = .;").unwrap();
    writeln!(out, "        . = . + {stack_size:#x};").unwrap();
    writeln!(out, "        . = ALIGN(16);").unwrap();
    writeln!(out, "        _stack_top = .;").unwrap();
    writeln!(out, "        _writable_end = .;").unwrap();
    writeln!(out, "    }} > {region}\n").unwrap();
    writeln!(
        out,
        "    ASSERT(_stack_top <= ORIGIN({region}) + LENGTH({region}), \"insufficient stack space\")"
    )
    .unwrap();

    writeln!(out, "    _binary_end = _data_end;").unwrap();
}

#[cfg(test)]
mod tests {
    use fstart_core::{
        BoardBuildPolicy, FirmwareImageConfig, MemoryMap, MemoryRegion, MonolithicConfig, Platform,
        RegionKind, SecurityConfig, SignatureAlgorithm, StageBuildConfig, StageLayout, hstr, hvec,
    };

    use super::{generate_linker_script, resolved_ram_stage};

    fn aspeed_xip(execution: Option<crate::plan::Span>) -> super::Xip {
        let span = |base, size| crate::plan::Span { base, size };
        super::Xip {
            platform: Platform::Armv5te,
            boot_image_format: crate::build_plan::BootImageFormat::AspeedSpi,
            boot_hart_id: 0,
            image: span(0, 0x1_0000),
            execution,
            writable: span(0x1e72_0000, 0x9000),
            heap: span(0x1e72_7000, 0x1000),
            stack: span(0x1e72_8000, 0x1000),
            descriptor: crate::layout::EncodedLayout::encode(
                0,
                &[
                    span(0, 0x1_0000).region(fstart_core::layout::RegionKind::Image),
                    span(0x1e72_0000, 0x9000).region(fstart_core::layout::RegionKind::Writable),
                ],
            )
            .unwrap(),
        }
    }

    #[test]
    fn aspeed_spi_head_opens_the_xip_image() {
        let script = super::resolved_xip(&aspeed_xip(None)).unwrap();
        let head = script.find("KEEP(*(.head.aspeed))").unwrap();
        let entry = script.find("KEEP(*(.text.entry))").unwrap();
        assert!(head < entry);
        assert!(script.contains("ASSERT(ADDR(.head) == ORIGIN(ROM)"));
    }

    #[test]
    fn aspeed_spi_head_requires_execute_in_place() {
        let execution = Some(crate::plan::Span {
            base: 0x8000_0000,
            size: 0x1_0000,
        });
        assert!(super::resolved_xip(&aspeed_xip(execution)).is_err());
    }
    use crate::layout::EncodedLayout;
    use crate::plan::Span;
    use fstart_core::layout::RegionKind as LayoutKind;

    fn sunxi_like_config() -> fstart_core::BoardConfig {
        fstart_core::BoardConfig {
            name: hstr("sunxi-test"),
            platform: Platform::Armv7,
            memory: MemoryMap {
                regions: hvec([
                    MemoryRegion {
                        name: hstr("sram"),
                        base: 0,
                        size: 0x8000,
                        kind: RegionKind::Ram,
                    },
                    MemoryRegion {
                        name: hstr("dram"),
                        base: 0x4000_0000,
                        size: 0x4000_0000,
                        kind: RegionKind::Ram,
                    },
                ]),
                flash_layout: None,
                car: None,
            },
            stages: StageLayout::MultiStage(hvec([
                fstart_core::StageConfig {
                    name: hstr("bootblock"),
                    build: StageBuildConfig {
                        load_next_stage: Some(hstr("main")),
                        ..StageBuildConfig::default()
                    },
                    load_addr: 0,
                    stack_size: 0x1000,
                    heap_size: None,
                    runs_from: fstart_core::RunsFrom::Ram,
                    compression: fstart_core::Compression::None,
                    data_addr: None,
                },
                fstart_core::StageConfig {
                    name: hstr("main"),
                    build: StageBuildConfig {
                        verify_firmware: true,
                        payload: true,
                        fdt: true,
                        ..StageBuildConfig::default()
                    },
                    load_addr: 0x4100_0000,
                    stack_size: 0x10000,
                    heap_size: None,
                    runs_from: fstart_core::RunsFrom::Ram,
                    compression: fstart_core::Compression::None,
                    data_addr: None,
                },
            ])),
            security: SecurityConfig {
                signing_algorithm: SignatureAlgorithm::Ed25519,
                required_digests: hvec([fstart_core::DigestAlgorithm::Sha256]),
            },
            payload: None,
            microcode: None,
            data_assets: heapless::Vec::new(),
            file_assets: heapless::Vec::new(),
            full_flash_image: false,
            build: BoardBuildPolicy::default(),
            acpi: None,
            smbios: None,
            smm: None,
            boot_hart_id: 0,
        }
    }

    #[test]
    fn heapless_scripts_define_no_heap_symbols() {
        for platform in [
            Platform::Armv7,
            Platform::Aarch64,
            Platform::Riscv64,
            Platform::X86_64,
        ] {
            for heap in [None, Some(0), Some(4096)] {
                let mut config = sunxi_like_config();
                config.platform = platform;
                let StageLayout::MultiStage(stages) = &mut config.stages else {
                    unreachable!()
                };
                stages[0].heap_size = heap;
                let script = generate_linker_script(
                    &config,
                    Some("bootblock"),
                    crate::build_plan::BootImageFormat::AllwinnerEgon,
                );
                let has_heap = heap.unwrap_or(0) != 0;
                assert_eq!(script.contains("_FSTART_HEAP ="), has_heap);
                assert_eq!(script.contains("_FSTART_HEAP_SIZE ="), has_heap);
                assert_eq!(script.contains(".fstart.heap (NOLOAD)"), has_heap);
            }
        }
    }

    #[test]
    fn ram_stage_resolution_embeds_descriptor_and_expects_ram_window() {
        let config = sunxi_like_config();
        let sram = Span {
            base: 0,
            size: 0x8000,
        };
        let boot_descriptor = EncodedLayout::encode(
            0,
            &[
                sram.region(LayoutKind::Image),
                sram.region(LayoutKind::Writable),
            ],
        )
        .unwrap();
        let bootblock = resolved_ram_stage(
            &config,
            "bootblock",
            &boot_descriptor,
            crate::build_plan::BootImageFormat::AllwinnerEgon,
        )
        .unwrap();
        assert!(bootblock.linker_script.contains("ENTRY(_head_jump)"));
        assert!(bootblock.linker_script.contains("KEEP(*(.head.egon))"));
        assert!(
            bootblock
                .linker_script
                .contains(".fstart.layout : ALIGN(8)")
        );
        assert_eq!(bootblock.memory, sram);
        bootblock.expectations.validate().unwrap();
        assert_eq!(bootblock.expectations.entry, Some(0));

        let main_window = Span {
            base: 0x4100_0000,
            size: 0x8000_0000 - 0x4100_0000,
        };
        let main_descriptor = EncodedLayout::encode(
            1,
            &[
                main_window.region(LayoutKind::Image),
                main_window.region(LayoutKind::Writable),
            ],
        )
        .unwrap();
        let main = resolved_ram_stage(
            &config,
            "main",
            &main_descriptor,
            crate::build_plan::BootImageFormat::AllwinnerEgon,
        )
        .unwrap();
        assert!(main.linker_script.contains("ENTRY(_start)"));
        assert!(!main.linker_script.contains("KEEP(*(.head.egon))"));
        assert_eq!(main.memory, main_window);
        main.expectations.validate().unwrap();

        // The descriptor is opt-in: legacy output has no layout section.
        assert!(
            !generate_linker_script(
                &config,
                Some("bootblock"),
                crate::build_plan::BootImageFormat::AllwinnerEgon
            )
            .contains(".fstart.layout")
        );
    }

    #[test]
    fn ram_stage_resolution_rejects_xip_flash_and_unknown_stages() {
        let config = sunxi_like_config();
        let descriptor = EncodedLayout::encode(
            0,
            &[Span {
                base: 0,
                size: 0x8000,
            }
            .region(LayoutKind::Image)],
        )
        .unwrap();
        assert!(
            resolved_ram_stage(
                &config,
                "postcar",
                &descriptor,
                crate::build_plan::BootImageFormat::AllwinnerEgon,
            )
            .unwrap_err()
            .contains("unknown stage")
        );
        let mut xip = sunxi_like_config();
        xip.memory
            .regions
            .push(MemoryRegion {
                name: hstr("flash"),
                base: 0x2000_0000,
                size: 0x0200_0000,
                kind: RegionKind::Rom,
            })
            .unwrap();
        // The bootblock load address stays in SRAM, but any flash storage
        // reservation keeps the XIP resolver authoritative.
        assert!(
            resolved_ram_stage(
                &xip,
                "bootblock",
                &descriptor,
                crate::build_plan::BootImageFormat::AllwinnerEgon
            )
            .unwrap_err()
            .contains("XIP")
        );
        let mut x86 = sunxi_like_config();
        x86.platform = Platform::X86_64;
        assert!(
            resolved_ram_stage(
                &x86,
                "bootblock",
                &descriptor,
                crate::build_plan::BootImageFormat::AllwinnerEgon
            )
            .unwrap_err()
            .contains("x86")
        );
    }

    #[test]
    fn ram_loaded_ffs_reserves_its_build_policy_window() {
        let config = fstart_core::BoardConfig {
            name: hstr("qemu-sifive-u"),
            platform: Platform::Riscv64,
            memory: MemoryMap {
                regions: hvec([MemoryRegion {
                    name: hstr("dram"),
                    base: 0x8000_0000,
                    size: 0x4000_0000,
                    kind: RegionKind::Ram,
                }]),
                flash_layout: None,
                car: None,
            },
            stages: StageLayout::Monolithic(MonolithicConfig {
                external: false,
                build: StageBuildConfig {
                    firmware_image: Some(FirmwareImageConfig {
                        temp_ram_buffer: None,
                    }),
                    ..StageBuildConfig::default()
                },
                load_addr: 0x8000_0000,
                stack_size: 0x4000,
                heap_size: None,
                data_addr: None,
            }),
            security: SecurityConfig {
                signing_algorithm: SignatureAlgorithm::Ed25519,
                required_digests: hvec([]),
            },
            payload: None,
            microcode: None,
            data_assets: heapless::Vec::new(),
            file_assets: heapless::Vec::new(),
            full_flash_image: false,
            build: BoardBuildPolicy {
                firmware_image: fstart_core::FirmwareImagePolicy::memory_mapped(
                    0x8000_0000,
                    0x1000_0000,
                ),
                ..BoardBuildPolicy::default()
            },
            acpi: None,
            smbios: None,
            smm: None,
            boot_hart_id: 0,
        };

        let script =
            generate_linker_script(&config, None, crate::build_plan::BootImageFormat::None);
        assert!(script.contains("RWDATA (rwx) : ORIGIN = 0x90000000"));
        assert!(script.contains(".bss (NOLOAD) : ALIGN(8) {"));
    }
}
