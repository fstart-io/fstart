//! Untrusted Intel descriptor-mode SPI flash dumps (IFD v1, v1.5, and v2):
//! `intel_flash::validate` never panics, and any accepted BIOS range lies
//! within the ROM image.
#![no_main]

use fstart_core::{
    ConstVec, IntelIfdFlashLayout, IntelIfdRegion as Kind, IntelIfdRegionConfig, memory::IfdVersion,
};
use fstart_image_build::intel_flash;
use libfuzzer_sys::fuzz_target;

const ROM_SIZE: usize = 0x8_0000; // 512 KiB (minimum valid IFD component size)

const fn layout(version: IfdVersion) -> IntelIfdFlashLayout {
    let regions = ConstVec::new(IntelIfdRegionConfig {
        kind: Kind::Descriptor,
        offset: 0,
        size: 0,
    })
    .push(IntelIfdRegionConfig {
        kind: Kind::Descriptor,
        offset: 0,
        size: 0x1000,
    })
    .push(IntelIfdRegionConfig {
        kind: Kind::Gbe,
        offset: 0x1000,
        size: 0x2000,
    })
    .push(IntelIfdRegionConfig {
        kind: Kind::Me,
        offset: 0x3000,
        size: 0x3_d000,
    })
    .push(IntelIfdRegionConfig {
        kind: Kind::Bios,
        offset: 0x4_0000,
        size: 0x4_0000,
    });
    IntelIfdFlashLayout::with_geometry(version, ROM_SIZE as u32, regions)
}

const LAYOUTS: [IntelIfdFlashLayout; 3] = [
    layout(IfdVersion::V1),
    layout(IfdVersion::V1_5),
    layout(IfdVersion::V2),
];

fuzz_target!(|data: &[u8]| {
    // Exercise size-mismatch and short-buffer rejection on raw input.
    let _ = intel_flash::validate(&LAYOUTS[0], data);

    // Populate a 512 KiB image whose 4 KiB descriptor comes from `data` so
    // libFuzzer reaches FLMAP/FRBA/FLREG decoding under default `-max_len`.
    let mut rom = vec![0x5a; ROM_SIZE];
    let n = data.len().min(4096);
    rom[..n].copy_from_slice(&data[..n]);

    for layout in &LAYOUTS {
        if let Ok(bios) = intel_flash::validate(layout, &rom) {
            assert!(bios.start < bios.end && bios.end <= rom.len());
        }
    }
});
