//! Synthetic ELF proof: compact storage within Intel runtime bounds, not hardware proof.
use fstart_core::layout::{Layout, RegionKind};
use fstart_image_build::{
    intel_plan::{IntelReservations, IntelStage, StageReservation},
    plan::Span,
};
use object::{Object, ObjectSection, ObjectSymbol};
use std::{fs, path::PathBuf, process::Command};

struct Scratch(PathBuf);
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn intel_packed_linker_retains_descriptors_and_rejects_growth() {
    let output = Command::new(std::env::var_os("RUSTC").unwrap_or_else(|| "rustc".into()))
        .args(["--print", "target-libdir"])
        .output()
        .unwrap();
    assert!(output.status.success());
    let libdir = PathBuf::from(String::from_utf8(output.stdout).unwrap().trim());
    let linker = libdir.parent().unwrap().join("bin/rust-lld");
    let scratch =
        Scratch(std::env::temp_dir().join(format!("fstart-intel-link-{}", std::process::id())));
    fs::create_dir_all(&scratch.0).unwrap();
    let object_path = scratch.0.join("fixture.o");
    let script = scratch.0.join("fixture.ld");
    let elf = scratch.0.join("fixture.elf");
    let flat = scratch.0.join("fixture.bin");
    let config = candidate();
    for (role, entry) in [
        (IntelStage::Bootblock, "_start"),
        (IntelStage::Postcar, "_start_postcar"),
        (IntelStage::Ramstage, "_start_ram"),
    ] {
        let stage = config.stage(role);
        let mut input = object::write::Object::new(
            object::BinaryFormat::Elf,
            object::Architecture::X86_64,
            object::Endianness::Little,
        );
        let text = input.add_section(
            Vec::new(),
            b".text.entry".to_vec(),
            object::SectionKind::Text,
        );
        let mut text_bytes = [0u8; 25];
        text_bytes[24] = 0xc3; // `ret` for synthetic `fstart_main`
        input.append_section_data(text, &text_bytes, 8);

        for (offset, name, kind) in [
            (0, ".data", object::SectionKind::Data),
            (8, ".fstart.anchor", object::SectionKind::Data),
            (16, ".bss", object::SectionKind::UninitializedData),
        ] {
            let section = input.add_section(Vec::new(), name.as_bytes().to_vec(), kind);
            if kind == object::SectionKind::UninitializedData {
                input.append_section_bss(section, 64, 16);
            } else {
                input.append_section_data(section, &[7; 16], 16);
            }
            let symbol = input.section_symbol(section);
            input
                .add_relocation(
                    text,
                    object::write::Relocation {
                        offset,
                        symbol,
                        addend: 0,
                        flags: object::RelocationFlags::Elf {
                            r_type: object::elf::R_X86_64_64,
                        },
                    },
                )
                .unwrap();
        }
        let entry_section = if matches!(role, IntelStage::Bootblock) {
            let boot =
                input.add_section(Vec::new(), b".x86boot".to_vec(), object::SectionKind::Text);
            input.append_section_data(boot, &[0; 16], 16);
            let reset =
                input.add_section(Vec::new(), b".reset".to_vec(), object::SectionKind::Text);
            input.append_section_data(reset, &[0; 16], 16);
            reset
        } else {
            text
        };
        input.add_symbol(object::write::Symbol {
            name: entry.as_bytes().to_vec(),
            value: 0,
            size: 16,
            kind: object::SymbolKind::Text,
            scope: object::SymbolScope::Linkage,
            weak: false,
            section: object::write::SymbolSection::Section(entry_section),
            flags: object::SymbolFlags::None,
        });
        let fstart_main = input.add_symbol(object::write::Symbol {
            name: b"fstart_main".to_vec(),
            value: 24,
            size: 1,
            kind: object::SymbolKind::Text,
            scope: object::SymbolScope::Linkage,
            weak: false,
            section: object::write::SymbolSection::Section(text),
            flags: object::SymbolFlags::None,
        });
        let stack_sizes = input.add_section(
            Vec::new(),
            b".stack_sizes".to_vec(),
            object::SectionKind::Metadata,
        );
        input.append_section_data(stack_sizes, &[0, 0, 0, 0, 0, 0, 0, 0, 0x40], 1);
        input
            .add_relocation(
                stack_sizes,
                object::write::Relocation {
                    offset: 0,
                    symbol: fstart_main,
                    addend: 0,
                    flags: object::RelocationFlags::Elf {
                        r_type: object::elf::R_X86_64_64,
                    },
                },
            )
            .unwrap();
        if matches!(role, IntelStage::Bootblock) {
            // The arch crate's routines that the script selects.
            for name in [&b"_setup_rom_page_tables"[..], b"_car_setup"] {
                input.add_symbol(object::write::Symbol {
                    name: name.to_vec(),
                    value: 0,
                    size: 0,
                    kind: object::SymbolKind::Text,
                    scope: object::SymbolScope::Linkage,
                    weak: false,
                    section: object::write::SymbolSection::Section(text),
                    flags: object::SymbolFlags::None,
                });
            }
        }
        fs::write(&object_path, input.write().unwrap()).unwrap();
        let original = fstart_image_build::linker::resolved_intel(
            &config,
            role,
            false,
            fstart_core::Platform::X86_64,
            true,
        )
        .unwrap();
        fs::write(&script, &original).unwrap();
        let link = || {
            Command::new(&linker)
                .args(["-flavor", "gnu", "--gc-sections", "-T"])
                .arg(&script)
                .arg(&object_path)
                .arg("-o")
                .arg(&elf)
                .output()
                .unwrap()
        };
        let result = link();
        assert!(
            result.status.success(),
            "{role:?}: {}",
            String::from_utf8_lossy(&result.stderr)
        );
        let bytes = fs::read(&elf).unwrap();
        let expectations = config
            .elf_expectations(role, fstart_core::Platform::X86_64)
            .unwrap();
        fstart_image_build::elf::validate(&bytes, &expectations).unwrap();
        if let Some(mut tight) = expectations.stack_audit.clone() {
            tight.budget = 64;
            let mut tight_expected = expectations;
            tight_expected.stack_audit = Some(tight);
            assert!(
                fstart_image_build::elf::validate(&bytes, &tight_expected)
                    .unwrap_err()
                    .contains("exceeds stack_size budget")
            );
        }
        let wrong_role = if role == IntelStage::Bootblock {
            IntelStage::Postcar
        } else {
            IntelStage::Bootblock
        };
        assert!(
            fstart_image_build::elf::validate(
                &bytes,
                &config
                    .elf_expectations(wrong_role, fstart_core::Platform::X86_64)
                    .unwrap()
            )
            .is_err()
        );
        let linked = object::File::parse(&*bytes).unwrap();
        assert_eq!(
            linked.entry(),
            if matches!(role, IntelStage::Bootblock) {
                0xfffffff0
            } else {
                stage.image.base
            }
        );
        let symbol = |name| {
            linked
                .symbols()
                .find(|s| s.name() == Ok(name))
                .unwrap()
                .address()
        };
        assert_eq!(symbol("_stack_top"), stage.stack_span().base + stage.stack);
        // Only a stage with a heap can link the allocator.
        if let Some(heap) = stage.heap_span() {
            assert_eq!(symbol("_FSTART_HEAP"), heap.base);
        } else {
            for name in ["_FSTART_HEAP", "_FSTART_HEAP_SIZE"] {
                assert!(!linked.symbols().any(|s| s.name() == Ok(name)), "{name}");
            }
            assert!(linked.section_by_name(".fstart.heap").is_none());
        }
        if role == IntelStage::Bootblock {
            assert_eq!(symbol("_data_start"), stage.writable.base);
        } else {
            assert!(stage.image.contains(symbol("_data_start"), 16));
        }
        let descriptor = linked.section_by_name(".fstart.layout").unwrap();
        let object::SectionFlags::Elf { sh_flags } = descriptor.flags() else {
            panic!("not ELF")
        };
        assert_eq!(sh_flags & u64::from(object::elf::SHF_WRITE), 0);
        assert_eq!(
            descriptor.data().unwrap(),
            config.descriptor(role).unwrap().as_bytes()
        );
        crate::build_board::write_flat_binary(&elf, &flat).unwrap();
        let flat_bytes = fs::read(&flat).unwrap();
        let stored_base = if role == IntelStage::Bootblock {
            symbol("_bootblock_base")
        } else {
            stage.image.base
        };
        let descriptor_offset = (descriptor.address() - stored_base) as usize;
        assert_eq!(
            &flat_bytes[descriptor_offset..descriptor_offset + descriptor.size() as usize],
            descriptor.data().unwrap()
        );
        if matches!(role, IntelStage::Bootblock) {
            assert_eq!(
                flat_bytes.len() as u64,
                stage.image.end().unwrap() - stored_base
            );
            assert!((flat_bytes.len() as u64) < stage.image.size);
            assert_eq!(
                linked.section_by_name(".reset").unwrap().address(),
                0xfffffff0
            );
        }
        // BSS/runtime reservations never pad initialized media storage.
        let data_load = symbol("_data_load");
        let offset = (data_load - stored_base) as usize;
        assert_eq!(&flat_bytes[offset..offset + 16], &[7; 16]);
        assert!(stage.image.contains(data_load, 16));
        if role != IntelStage::Bootblock {
            assert_eq!(data_load, symbol("_data_start"));
            assert!((flat_bytes.len() as u64) < stage.image.size);
        }
        if role == IntelStage::Bootblock {
            fstart_image_build::intel_fit::validate_pointer_section(&bytes).unwrap();
            let slot = (fstart_image_build::intel_fit::POINTER - stored_base) as usize;
            assert_eq!(&flat_bytes[slot..slot + 8], &[0xff; 8]);
            let overlap = original.replace("KEEP(*(.x86boot))", "KEEP(*(.x86boot)) . += 4096;");
            fs::write(&script, overlap).unwrap();
            let result = link();
            assert!(!result.status.success());
            assert!(
                String::from_utf8_lossy(&result.stderr)
                    .contains("startup overlaps Intel FIT pointer")
            );
            fs::write(&script, &original).unwrap();
        }
        // Actual storage grows and shrinks with initialized content, while
        // adding uninitialized BSS consumes only the protected RAM window.
        for (pattern, extra, expected_growth) in [
            ("*(.text .text.* .ltext .ltext.*)", 4096, 4096),
            ("*(.bss .bss.* .lbss .lbss.*)", 4096, 0),
        ] {
            let changed = original.replace(pattern, &format!("{pattern} . += {extra};"));
            fs::write(&script, changed).unwrap();
            let result = link();
            assert!(
                result.status.success(),
                "{}",
                String::from_utf8_lossy(&result.stderr)
            );
            fstart_image_build::elf::validate(
                &fs::read(&elf).unwrap(),
                &config
                    .elf_expectations(role, fstart_core::Platform::X86_64)
                    .unwrap(),
            )
            .unwrap();
            crate::build_board::write_flat_binary(&elf, &flat).unwrap();
            assert_eq!(
                fs::metadata(&flat).unwrap().len(),
                flat_bytes.len() as u64 + expected_growth
            );
            fs::write(&script, &original).unwrap();
            assert!(link().status.success());
            crate::build_board::write_flat_binary(&elf, &flat).unwrap();
            assert_eq!(fs::read(&flat).unwrap(), flat_bytes);
        }
        let bloated = original.replace(
            "*(.bss .bss.* .lbss .lbss.*)",
            &format!(
                "*(.bss .bss.* .lbss .lbss.*) . += {:#x};",
                stage.writable.size
            ),
        );
        assert_ne!(bloated, original);
        fs::write(&script, bloated).unwrap();
        assert!(
            !link().status.success(),
            "{role:?} silently grew into heap/stack"
        );
        let bloated = original.replace(
            "*(.text .text.* .ltext .ltext.*)",
            &format!(
                "*(.text .text.* .ltext .ltext.*) . += {:#x};",
                stage.image.size
            ),
        );
        assert_ne!(bloated, original);
        fs::write(&script, bloated).unwrap();
        assert!(
            !link().status.success(),
            "{role:?} silently exceeded code capacity"
        );
    }
}

// Candidate capacities for validation, not a second authored board profile.
fn candidate() -> IntelReservations {
    let span = |base, size| Span { base, size };
    IntelReservations {
        cache_as_ram: fstart_image_build::intel_plan::CacheAsRam::Native,
        flash: span(0xffc00000, 0x400000),
        firmware: span(0xffe80000, 0x180000),
        bootstrap_ram: span(0x100000, 0x3ff00000),
        bootblock: StageReservation {
            image: span(0xffe80000, 0x180000),
            writable: span(0xfef00000, 0x80000),
            stack: 0x2000,
            heap: 0,
        },
        postcar: StageReservation {
            image: span(0x1000000, 0x10000),
            writable: span(0x1010000, 0x10000),
            stack: 0x2000,
            heap: 0,
        },
        ramstage: StageReservation {
            image: span(0x4000000, 0x400000),
            writable: span(0x4400000, 0xc00000),
            stack: 0x400000,
            heap: 0x200000,
        },
        low_memory: span(0, 0x100000),
        store: span(0x5000000, 0x400000),
    }
}

#[test]
fn stages_keep_fixed_budgets_and_distinct_wire_identities() {
    let config = candidate();
    assert_eq!(config.bootblock.image, config.firmware);
    for (index, role) in [
        IntelStage::Bootblock,
        IntelStage::Postcar,
        IntelStage::Ramstage,
    ]
    .into_iter()
    .enumerate()
    {
        let encoded = config.descriptor(role).unwrap();
        let layout = Layout::parse(encoded.as_bytes()).unwrap();
        assert_eq!(layout.stage_index(), index as u16);
        let stack = layout.region(RegionKind::Stack).unwrap();
        let writable = layout.region(RegionKind::Writable).unwrap();
        assert_eq!(stack.base + stack.size, writable.base + writable.size);
        assert_eq!(layout.region(RegionKind::Heap).is_some(), index == 2);
        for (kind, stage) in [
            (RegionKind::BootstrapPostcar, config.postcar),
            (RegionKind::BootstrapMainstage, config.ramstage),
        ] {
            let window = layout.region(kind).unwrap();
            assert_eq!(window.base, stage.image.base);
            assert_eq!(window.end(), Some(stage.writable.end().unwrap()));
        }
        let store = layout.region(RegionKind::FirmwareStore).unwrap();
        assert_eq!(store.base, config.store.base);
        assert_eq!(store.size, config.store.size);
    }
}

#[test]
fn rejects_colliding_lifetimes_bad_reset_mapping_and_exhausted_budgets() {
    let mut config = candidate();
    config.store = config.postcar.writable;
    assert!(config.validate().unwrap_err().contains("overlaps"));
    let mut config = candidate();
    config.bootblock.image.base -= 4096;
    assert!(config.validate().unwrap_err().contains("reset"));
    let mut config = candidate();
    config.ramstage.stack = config.ramstage.writable.size;
    assert!(config.validate().unwrap_err().contains("capacity"));
    let mut config = candidate();
    config.postcar.image.base = u64::MAX - 4095;
    assert!(config.validate().is_err());
    let mut config = candidate();
    config.bootstrap_ram.size = 0x4700000;
    assert!(config.ramstage.image.end().unwrap() <= config.bootstrap_ram.end().unwrap());
    assert!(config.validate().unwrap_err().contains("complete stage"));
}
