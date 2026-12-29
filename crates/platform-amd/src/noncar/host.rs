// SPDX-License-Identifier: MIT OR Apache-2.0
extern crate std;
use super::DieSoc;
use crate::host::{Host, STAGE_UNIT, packed};

pub trait HostSoc: DieSoc {
    const RELEASE_ONLY: bool;
    const SOURCE: packed::Source;
}

pub fn host<S: HostSoc>(max_cpus: u16) -> Host {
    Host {
        name: <S as crate::soc::Init>::NAME,
        max_cpus,
        tseg_size: super::TSEG_SIZE.into(),
        release_only: S::RELEASE_ONLY,
        i2c_input: true,
        image: crate::host::Image::Packed(std::vec![packed::Half {
            soc: <S as crate::soc::Init>::NAME,
            stage: STAGE_UNIT.into(),
            layout: S::LAYOUT,
            bios_directory: S::BIOS_DIRECTORY,
            apob_destination: Some(S::APOB.base),
            source: S::SOURCE,
        }]),
        option_store: S::NVRAM.map(
            |region| fstart_image_build::options::OptionStore::Varstore {
                offset: (region.base - S::LAYOUT.flash.base) as u32,
                size: region.size as u32,
            },
        ),
    }
}

#[cfg(test)]
mod tests;
