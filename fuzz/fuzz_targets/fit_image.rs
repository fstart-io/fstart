//! FIT images and read-only FDT views: parsing arbitrary bytes never panics,
//! indexes out of bounds, or loops indefinitely.
#![no_main]

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    if let Ok(view) = fstart_fdt::FdtView::new(data) {
        let _ = view.total_size();
        for rsv in view.memory_reservations() {
            let _ = (rsv.address, rsv.size);
        }
        for child in view.root().children() {
            let _ = child.name();
            for prop in child.properties() {
                let _ = (prop.name(), prop.as_str(), prop.as_u32(), prop.as_u64());
                for s in prop.as_str_list() {
                    let _ = s.len();
                }
            }
            if let Ok(Some(regs)) = child.reg() {
                for entry in regs {
                    let _ = (entry.address, entry.size);
                }
            }
        }
    }

    if let Ok(fit) = fstart_boot::fit::FitImage::parse(data) {
        let _ = (fit.description(), fit.address_cells(), fit.fdt_size());
        for img in fit.images() {
            let _ = (
                img.name(),
                img.description(),
                img.image_type(),
                img.compression(),
                img.arch(),
                img.os_type(),
                img.load_addr(),
                img.entry_addr(),
                img.data(),
                img.data_size(),
            );
            for hash in img.hashes() {
                let _ = (hash.algo(), hash.value());
            }
        }
        for cfg in fit.configurations() {
            let _ = (
                cfg.name(),
                cfg.description(),
                cfg.kernel(),
                cfg.ramdisk(),
                cfg.fdt_name(),
                cfg.firmware(),
                cfg.compatible(),
            );
            for l in cfg.loadables() {
                let _ = l.len();
            }
        }
        let _ = fit.resolve_boot_images(None);
    }
});
