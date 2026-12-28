use super::*;
#[test]
fn conventional_capability_walk_is_bounded_and_rejects_cycles_and_bad_pointers() {
    let mut ram = [0u32; 1024];
    let device = EcamDevice::<ExactReads>::at_config_base(
        PciAddress::new(0, 0, 0, 0),
        ram.as_mut_ptr() as usize,
    );
    device.write32(0, 0x12341022);
    device.write16(0x06, 0x10);
    device.write8(0x34, 0x40);
    device.write16(0x40, 0x6005);
    device.write16(0x60, 0x0010);
    assert_eq!(device.find_capability(0x10), Some(0x60));
    assert_eq!(device.try_find_capability(0x11, 0xf0), Ok(None));
    device.write8(0x61, 0x40);
    assert_eq!(device.find_capability(0x11), None);
    assert_eq!(
        device.try_find_capability(0x11, 0xf0),
        Err(CapabilityListError::Cycle(0x40))
    );
    device.write8(0x34, 0x41);
    assert_eq!(device.find_capability(0x10), None);
    device.write8(0x34, 0xfc);
    device.write16(0xfc, 0x0010);
    assert_eq!(device.find_capability(0x10), Some(0xfc));
    assert_eq!(
        device.try_find_capability(0x10, 0xf0),
        Err(CapabilityListError::InvalidPointer(0xfc))
    );
    device.write8(0x0e, 2);
    assert_eq!(device.find_capability(0x10), None);
}

#[test]
fn dword_reads_extract_every_byte_and_word() {
    let mut ram = [0u32; 1024];
    ram[1] = 0xddcc_bbaa;
    ram[1023] = 0x4433_2211;
    let device = EcamDevice::<DwordReads>::at_config_base(
        PciAddress::new(0, 0, 0, 0),
        ram.as_mut_ptr() as usize,
    );
    assert_eq!(
        [4, 5, 6, 7].map(|reg| device.read8(reg)),
        [0xaa, 0xbb, 0xcc, 0xdd]
    );
    assert_eq!([4, 6].map(|reg| device.read16(reg)), [0xbbaa, 0xddcc]);
    assert_eq!(device.try_read16(5), None);
    assert_eq!((device.read8(0xfff), device.read16(0xffe)), (0x44, 0x4433));
    assert_eq!(
        (device.try_read8(0x1000), device.try_read16(0xfffe)),
        (None, None)
    );
    // A write stays as narrow as it is.
    device.write8(5, 0x11);
    assert_eq!(device.read32(4), 0xddcc_11aa);
}
