//! An ATOM video BIOS as the firmware takes it from the FFS and writes a
//! board's displays into it. Reading and patching never panics, and a
//! patched ROM is as long as the ROM it was made from, with an image that
//! still sums to zero.
#![no_main]

use fstart_driver_amd::gfx::{
    atom::{Memory, MemoryType, VideoBios},
    phx::{Connector, display_paths},
};
use fstart_pci::rom;
use libfuzzer_sys::fuzz_target;

/// The byte AMD's images keep their checksum in.
const CHECKSUM: usize = 0x21;

fn sum(bytes: &[u8]) -> u8 {
    bytes.iter().fold(0, |sum, &b| sum.wrapping_add(b))
}

fuzz_target!(|data: &[u8]| {
    // Only an image that sums to zero is read: make the input one, so that
    // a mutation reaches the tables instead of failing the sum.
    let mut rom = data.to_vec();
    let size = rom::x86_size(&rom).filter(|&size| size <= rom.len());
    if let Some(image) = size.map(|size| &mut rom[..size]) {
        image[CHECKSUM] = image[CHECKSUM].wrapping_sub(sum(image));
    }
    let Ok(bios) = VideoBios::parse(&rom, 0x1002, 0x15bf) else {
        return;
    };
    let size = size.expect("a video BIOS without an image");
    let mut paths = display_paths(&[
        Connector::Edp,
        Connector::Dp,
        Connector::Hdmi,
        Connector::DpTypeC,
        Connector::DpTypeC,
    ]);
    let memory = Memory {
        kind: MemoryType::Ddr5,
        channels: 2,
    };
    if let Ok(patched) = bios.with_displays(&paths, memory) {
        assert_eq!(patched.len(), rom.len());
        assert_eq!(sum(&patched[..size]), 0);
        assert_eq!(patched[size..], rom[size..]);
    }
    // An AUX channel and an HPD input the tables' IDs cannot count.
    paths[1].aux = 0xfe;
    paths[2].hpd = 0xfe;
    let _ = bios.with_displays(&paths, memory);
});
