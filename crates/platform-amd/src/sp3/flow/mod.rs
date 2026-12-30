extern crate alloc;

use crate::silicon::hw::{PrimaryFch, post};
use crate::sp3::silicon::{self, Generation};
use fstart_amdfw_format::anchor::FlashAnchor;
use fstart_amdfw_format::directory::bios;
use fstart_core::services::memory_detect::E820State;
use fstart_driver_amd::apob::sysmap;
use fstart_driver_amd::apob::{self, Apob};
use tock_registers::interfaces::Readable;

use crate::layout::Region;
use crate::media::Booted;
use crate::sp3::layout;

pub(crate) mod handoff;
pub(crate) mod slots;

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

/// The flash anchor patch site: where the slots of an RO/A or RO/A/B flash
/// are. The image builder fills it in for those layouts only.
#[repr(transparent)]
struct AnchorSite(core::cell::UnsafeCell<FlashAnchor>);

// SAFETY: only the image builder writes it; the reset image only reads.
unsafe impl Sync for AnchorSite {}

#[used]
static FLASH_ANCHOR: AnchorSite =
    AnchorSite(core::cell::UnsafeCell::new(FlashAnchor::placeholder()));

fn read_phys(address: u64, buf: &mut [u8]) {
    buf.iter_mut().zip(address..).for_each(|(b, a)| {
        // SAFETY: the ROM2 window, read-only device memory, or the reset
        // image's own anchor, all identity-mapped by its page tables.
        *b = unsafe { fstart_core::mmio::read8(a as *const u8) }
    });
}

fn flash_slice(address: u64, len: u32) -> &'static [u8] {
    // SAFETY: a range of the ROM2 window; nothing writes flash during boot.
    unsafe { core::slice::from_raw_parts(address as *const u8, len as usize) }
}

pub(crate) struct Flash {
    pub booted: Booted,
    pub ffs: Region,
    pub slot_root: Option<[u8; fstart_core::ffs::ROOT_SIZE]>,
    pub slots: Option<(slots::Slots, fstart_stage::slot::BootRegion)>,
}

pub(crate) fn flash(
    fch: &PrimaryFch,
    generation: Generation,
    timer: fstart_driver_amd::ccx::tsc::Tsc,
) -> Flash {
    let booted = crate::server::booted(generation.profile(), generation.bios_directory());
    let mut ffs = layout::FFS_WINDOW;
    let mut slot_root = None;
    let mut found = None;
    if let Some(anchor) = slots::anchor(|| {
        // Volatile, so the linked placeholder is not folded into the code.
        let mut anchor = [0; core::mem::size_of::<FlashAnchor>()];
        read_phys(FLASH_ANCHOR.0.get() as u64, &mut anchor);
        FlashAnchor::parse(&anchor)
    }) {
        let slots = slots::Slots::of(&anchor).or_halt("slot layout");
        ffs = Region::new(
            layout::ROM2.base + u64::from(anchor.ffs_offset.get()),
            anchor.ffs_size.get().into(),
        );
        // SAFETY: the BSP, from DRAM, before anything else uses the engine.
        let half = || unsafe { crate::server::locate(fch, timer, &booted) };
        let region = slots::resolve(&slots, &anchor, half, timer, ffs);
        if region.rw_slot().is_some() {
            ffs = Region::new(region.ffs.base, region.ffs.size);
            slot_root = slots::root(&region);
        }
        found = Some((slots, region));
    }
    fstart_log::info!("sp3: FFS at {:#x}+{:#x}", ffs.base, ffs.size);
    Flash {
        booted,
        ffs,
        slot_root,
        slots: found,
    }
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
