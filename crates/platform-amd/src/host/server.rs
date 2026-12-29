// SPDX-License-Identifier: MIT OR Apache-2.0
//! The host build of a server board (SP3, SP5, SP6): a flash half per SoC it
//! lists, each ending with the reset image.
extern crate std;
use super::{Host, Image, STAGE_UNIT, packed};
use crate::board::{Board, SocId};
use crate::layout::{Layout, Region};
use crate::rs::Variant;
use fstart_amdfw_format::efs::BiosDirectorySlot;
use fstart_image_build::options::OptionStore;
use std::{format, string::String, vec::Vec};

/// What the build needs to know of a SoC.
struct Server {
    layout: Layout,
    bios_directory: BiosDirectorySlot,
    /// Where the PSP writes the APOB, if the firmware tables don't say.
    apob: Option<u64>,
    /// The settings store.
    nvram: Option<Region>,
    tseg_size: u64,
}

fn rs<V: Variant>() -> Server {
    Server {
        layout: V::LAYOUT,
        bios_directory: BiosDirectorySlot::Family19h,
        apob: Some(V::APOB.base),
        nvram: V::NVRAM,
        tseg_size: crate::rs::TSEG_SIZE.into(),
    }
}

const fn sp3(bios_directory: BiosDirectorySlot) -> Server {
    Server {
        layout: crate::sp3::layout::LAYOUT,
        bios_directory,
        apob: None,
        nvram: Some(crate::sp3::layout::NVRAM),
        tseg_size: crate::sp3::smm::TSEG_SIZE,
    }
}

fn server(soc: SocId) -> Result<Server, String> {
    Ok(match soc {
        SocId::Naples => sp3(BiosDirectorySlot::Family17hModel00),
        SocId::Rome => sp3(BiosDirectorySlot::Family17hModel30),
        SocId::Milan => sp3(BiosDirectorySlot::Family19h),
        SocId::Genoa => rs::<crate::genoa::Stones>(),
        SocId::Siena => rs::<crate::siena::Dense>(),
        SocId::Turin => Server {
            layout: crate::turin::PLACEMENT.layout().check(),
            bios_directory: BiosDirectorySlot::Family19h,
            apob: Some(crate::turin::PLACEMENT.apob),
            nvram: None,
            tseg_size: crate::turin::TSEG_SIZE.into(),
        },
        soc => return Err(format!("{} is not a server SoC", soc.name())),
    })
}

/// The host data of board `B`, whose SoCs are in the order their boot ROMs
/// search the flash.
pub fn host<B: Board>() -> Result<Host, String> {
    if B::SOCS.len() > 2 {
        let (name, socs) = (B::NAME, B::SOCS.len());
        return Err(format!("{name}: {socs} SoCs, but a flash has two halves"));
    }
    let mut servers = Vec::new();
    for &soc in B::SOCS {
        let mut server = server(soc)?;
        if let Some(placement) = B::PLACEMENTS.iter().find(|p| p.soc == soc) {
            if !placement.check() {
                let soc = soc.name();
                return Err(format!(
                    "{soc}: the APOB is not between stack and reset image"
                ));
            }
            server.layout = placement.layout().check();
            server.apob = Some(placement.apob);
        }
        servers.push((soc, server));
    }
    let (_, first) = servers.first().ok_or("a board without a SoC")?;
    let layout = first.layout;
    if servers.iter().any(|(_, s)| s.layout.ffs != layout.ffs) {
        return Err(format!("{}: the halves need one FFS window", B::NAME));
    }
    let one_stage = servers.iter().all(|(_, s)| s.layout == layout);
    let store = first.nvram;
    Ok(Host {
        name: B::NAME,
        max_cpus: B::MAX_CPUS,
        // One SMM image, which must fit the smallest TSEG.
        tseg_size: servers.iter().map(|(_, s)| s.tseg_size).min().unwrap_or(0),
        release_only: !B::SOCS.iter().all(|soc| soc.sp3()),
        i2c_input: false,
        // In each half, if every SoC has one.
        option_store: store
            .filter(|_| servers.iter().all(|(_, s)| s.nvram == store))
            .map(|store| OptionStore::Varstore {
                offset: (store.base - layout.flash.base) as u32,
                size: store.size as u32,
            }),
        image: Image::Packed(
            (servers.into_iter())
                .map(|(soc, server)| packed::Half {
                    soc: soc.name(),
                    stage: match one_stage {
                        true => STAGE_UNIT.into(),
                        false => format!("stage-{}", soc.name()),
                    },
                    bios_directory: server.bios_directory,
                    apob_destination: server.apob,
                    source: packed::Source {
                        reset_offset: (layout.flash.size - server.layout.image.size) as u32,
                        psp: Default::default(),
                    },
                    layout: server.layout,
                })
                .collect(),
        ),
    })
}

#[cfg(test)]
#[path = "server_tests.rs"]
mod tests;
