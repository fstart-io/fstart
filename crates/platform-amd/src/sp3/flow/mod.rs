extern crate alloc;

use crate::silicon::hw::post;
use crate::sp3::silicon::{self, Generation};
use fstart_amdfw_format::directory::bios;
use fstart_core::services::memory_detect::E820State;
use fstart_driver_amd::apob::sysmap;
use fstart_driver_amd::apob::{self, Apob};
use tock_registers::interfaces::Readable;

use crate::layout::Region;
use crate::media::Booted;

pub(crate) mod handoff;

pub(crate) fn fail(step: &str) -> ! {
    fstart_log::error!("sp3: {} failed, halting", step);
    fstart_log::flush();
    fstart_arch::x86::boot::halt()
}

pub(crate) trait OrHalt<T> {
    fn or_halt(self, step: &str) -> T;
}

impl<T, E> OrHalt<T> for Result<T, E> {
    fn or_halt(self, step: &str) -> T {
        self.unwrap_or_else(|_| fail(step))
    }
}

impl<T> OrHalt<T> for Option<T> {
    fn or_halt(self, step: &str) -> T {
        self.unwrap_or_else(|| fail(step))
    }
}

pub(crate) fn step(code: u8, name: &str) {
    post(code);
    fstart_log::info!("sp3: [{:#x}] {}", code, name);
}

pub(crate) struct Ctx<'a> {
    pub soc: &'a silicon::Ctx,
    pub smm: Option<crate::smm::SmmConfig<crate::sp3::smm::Sp3>>,
}

/// The APOB from BIOS directory entry 0x61 (PSP_APOB §3.5); logs the ABL
/// event log.
pub(crate) fn read_apob(booted: &Booted, generation: Generation) -> (Apob<'static>, Region) {
    let address = booted
        .find(bios::APOB)
        .map(|(_, entry)| entry.destination())
        .filter(|&d| d != u64::MAX)
        .or_halt("APOB directory entry");
    // SAFETY: the PSP wrote the APOB there before releasing x86; it is
    // reserved in e820 and only read.
    let apob =
        unsafe { Apob::from_address(address, generation.silicon().into()) }.or_halt("APOB header");
    for event in apob::event::all_events(&apob).flatten() {
        let (instance, e) = event;
        fstart_log::info!(
            "apob: event {:#x} class {:#x} info {:#x} data {:#x} {:#x}",
            instance,
            e.class,
            e.info,
            e.data_a,
            e.data_b
        );
    }
    let span = Region::new(address, apob.reserved_size());
    (apob, span)
}

pub(crate) fn memory_regions(
    apob: &Apob<'_>,
    generation: Generation,
) -> heapless::Vec<sysmap::Region, { sysmap::MAX_REGIONS }> {
    let map = sysmap::system_memory_map(apob).or_halt("APOB memory map");
    sysmap::memory_map(generation.silicon().into(), map.top, map.holes()).or_halt("memory map")
}

pub(crate) fn plan_einj(
    ctx: &silicon::Ctx,
    e820: &E820State,
    reserved: &mut crate::flow::Reserved,
) -> Option<crate::sp3::smm::EinjConfig> {
    if ctx.generation == fstart_driver_amd::cpu::Silicon::Ssp
        && (1..=2).contains(&ctx.topology.sockets)
    {
        use fstart_driver_amd::{
            df::Target,
            df::{self, v3},
            psp::ras,
            smn::Smn,
        };
        let mut config = crate::sp3::smm::EinjConfig {
            sockets: ctx.topology.sockets,
            ..Default::default()
        };
        for socket in 0..config.sockets {
            config.df[usize::from(socket)] = fstart_driver_amd::df::node_address(socket, 4);
            config.buses[usize::from(socket)] = ctx
                .topology
                .root_bridges
                .iter()
                .find(|r| r.socket == socket && r.index == 0)?
                .bus_base;
        }
        let map = df::dram::read::<v3::Df3, _>(&ctx.df, 0, Target::Instance(v3::CCM0));
        config.targets =
            crate::sp3::einj::plan_targets(config.sockets, e820.entries(), &map.rules, |address| {
                ras::memory_target(
                    address,
                    config.sockets,
                    |socket, instance, reg| unsafe {
                        ctx.df
                            .reg(
                                socket,
                                if instance == ras::BROADCAST {
                                    Target::Node
                                } else {
                                    Target::Instance(instance)
                                },
                                reg,
                            )
                            .get()
                    },
                    |socket, address| unsafe {
                        Smn::on_bus(ctx.pci, config.buses[usize::from(socket)]).read32(address)
                    },
                )
            });
        for page in scratch_pages(&config).filter(|&page| page != crate::sp3::einj::SCRATCH) {
            reserved
                .push(page..page + crate::sp3::einj::SCRATCH_SIZE)
                .ok()
                .or_halt("EINJ scratch reservation");
        }
        return Some(config);
    }
    let _ = ctx;
    None
}

fn scratch_pages(config: &crate::sp3::smm::EinjConfig) -> impl Iterator<Item = u64> + '_ {
    let page = |target: u64| target & !(crate::sp3::einj::SCRATCH_SIZE - 1);
    (config.targets.iter().enumerate())
        .filter(|(_, target)| **target != 0)
        .filter(move |&(i, &target)| {
            !config.targets[..i]
                .iter()
                .any(|&earlier| earlier != 0 && page(earlier) == page(target))
        })
        .map(move |(_, &target)| page(target))
}

pub(crate) fn clear_einj_scratch(config: &crate::sp3::smm::EinjConfig) {
    for page in scratch_pages(config) {
        // SAFETY: the legacy reserved scratch or a page the flow removed
        // from usable RAM; all DRAM is identity mapped by the reset image.
        unsafe {
            core::ptr::write_bytes(page as *mut u8, 0, crate::sp3::einj::SCRATCH_SIZE as usize)
        };
    }
}
