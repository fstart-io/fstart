//! The SP3 settings store ([`crate::sp3::layout::NVRAM`]) and the options'
//! form handed to the UEFI payload ([`crate::options`] reads the store at
//! boot).

#[cfg(feature = "payload-uefi")]
use super::Ctx;

/// The settings store as the payload's variable storage, and the options'
/// form for its menu. The store is writable only if the SPI100 command
/// engine reads the EFS of the booted half as the ROM window shows it: the
/// halves have the same FFS, but not the same EFS.
#[cfg(feature = "payload-uefi")]
pub(crate) fn storage(ctx: &Ctx<'_>) -> Option<crate::options::FlashStorage> {
    use fstart_driver_amd::fch::spi::flash::Extent;

    let nvram = crate::sp3::layout::NVRAM;
    let extent = Extent {
        offset: ctx.booted.offset + (nvram.base - crate::sp3::layout::ROM2.base) as u32,
        size: nvram.size as u32,
    };
    const EFS: u32 = 0x2_0000;
    let probe = &ctx.booted.rom[EFS as usize..][..64];
    // SAFETY: the FCH decodes SPI100 at its fixed base (FCH reset tasks);
    // the payload launcher is the only user of the command engine, and the
    // stage runs from DRAM.
    unsafe {
        crate::options::storage(
            ctx.soc.timer,
            fstart_driver_amd::fch::spi::Sharing::Exclusive,
            extent,
            ctx.booted.offset + EFS,
            probe,
        )
    }
}
