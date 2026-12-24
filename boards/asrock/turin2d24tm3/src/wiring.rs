// SPDX-License-Identifier: MIT OR Apache-2.0
//! Board wiring for ASRock Rack TURIN2D24TM3-2L+ (`fmad-coreboot`
//! `devicetree.cb`, `bootblock.c`, `mainboard.c`).

use fstart_driver_amd::{
    ccx::tsc::Tsc,
    dxio::mpio::{Port, ask::LinkSpeed, session},
    fch::{
        FchHw, SPI_BASE,
        espi::{self, Generation, IoRange},
        gpio::{Perst, Pin},
    },
};

/// Static board SMBIOS identity; enriched from the BMC FRU when available.
pub const BASE_SMBIOS: fstart_acpi::smbios::SmbiosIdentity<'static> =
    fstart_acpi::smbios::SmbiosIdentity::new("ASRock Rack", "TURIN2D24TM3-2L+");

pub fn smbios_identity<'a>(
    fru: Option<&'a fstart_driver_ipmi::fru::FruIdentity>,
) -> fstart_acpi::smbios::SmbiosIdentity<'a> {
    match fru {
        Some(fru) => fru.apply_to(BASE_SMBIOS),
        None => BASE_SMBIOS,
    }
}

pub fn read_fru(timer: Tsc) -> Option<fstart_driver_ipmi::fru::FruIdentity> {
    // SAFETY: firmware runs alone before SMM and the OS; eSPI opened `0xca2/4`.
    let mut kcs =
        unsafe { fstart_driver_ipmi::kcs::Kcs::new(crate::KCS_PORT, crate::KCS_SPACING, timer) }
            .with_poll_budget(50_000);
    if !kcs.idle() {
        return None;
    }
    fstart_core::task::block_on(fstart_driver_ipmi::fru::FruIdentity::read_system(
        &mut kcs, None,
    ))
}

/// Socket 0 fixed PCIe ports (mapped to MPIO RBs from `dxio::brh`).
pub const PORTS: [session::Config<'static>; 14] = [
    // RB 1 bonus lanes (M.2 / Samsung 980 PRO, Gen3 x4 -> 0000:51:00.0)
    session::Config {
        port: Port {
            max_speed: LinkSpeed::Gen3,
            target_speed: LinkSpeed::Gen3,
            ..Port::pcie(128, 131)
        },
        phy: &[],
        speed: &[],
    },
    // RB 1 bonus lane 134 (onboard AST2600 BMC VGA, Gen2 x1 -> 0000:53:00.0)
    session::Config {
        port: Port {
            max_speed: LinkSpeed::Gen2,
            target_speed: LinkSpeed::Gen2,
            ..Port::pcie(134, 134)
        },
        phy: &[],
        speed: &[],
    },
    // RB 1 bonus lane 135 (Intel I350 2x1G, Gen2 x1 -> 0000:54:00.0/1)
    session::Config {
        port: Port {
            max_speed: LinkSpeed::Gen2,
            target_speed: LinkSpeed::Gen2,
            ..Port::pcie(135, 135)
        },
        phy: &[],
        speed: &[],
    },
    // RB 2 (bus 0x00, x16)
    session::Config {
        port: Port::pcie(48, 63),
        phy: &[],
        speed: &[],
    },
    // RB 7 (bus 0x10, x16)
    session::Config {
        port: Port::pcie(16, 31),
        phy: &[],
        speed: &[],
    },
    // RB 6 (bus 0x30, four x4 slots/NVMe)
    session::Config {
        port: Port::pcie(84, 87),
        phy: &[],
        speed: &[],
    },
    session::Config {
        port: Port::pcie(80, 83),
        phy: &[],
        speed: &[],
    },
    session::Config {
        port: Port::pcie(92, 95),
        phy: &[],
        speed: &[],
    },
    session::Config {
        port: Port::pcie(88, 91),
        phy: &[],
        speed: &[],
    },
    // RB 5 (bus 0x60, x16)
    session::Config {
        port: Port::pcie(32, 47),
        phy: &[],
        speed: &[],
    },
    // RB 0 (bus 0x70, four x4)
    session::Config {
        port: Port::pcie(4, 7),
        phy: &[],
        speed: &[],
    },
    session::Config {
        port: Port::pcie(0, 3),
        phy: &[],
        speed: &[],
    },
    session::Config {
        port: Port::pcie(12, 15),
        phy: &[],
        speed: &[],
    },
    session::Config {
        port: Port::pcie(8, 11),
        phy: &[],
        speed: &[],
    },
];

/// Socket 1 fixed PCIe ports from `fmad-coreboot` `devicetree.cb` (domains 8..f).
pub const S1_PORTS: [session::Config<'static>; 12] = [
    // Domain d: Patriot M.2 P320 NVMe (Gen3 x4 -> 0000:d1:00.0)
    session::Config {
        port: Port {
            max_speed: LinkSpeed::Gen3,
            target_speed: LinkSpeed::Gen3,
            ..Port::pcie(128, 131)
        },
        phy: &[],
        speed: &[],
    },
    // Domain 8: Intel E810 2x25G NIC (0000:81:00.0/1)
    session::Config {
        port: Port::pcie(48, 63),
        phy: &[],
        speed: &[],
    },
    // Domain 9
    session::Config {
        port: Port::pcie(20, 23),
        phy: &[],
        speed: &[],
    },
    session::Config {
        port: Port::pcie(16, 19),
        phy: &[],
        speed: &[],
    },
    session::Config {
        port: Port::pcie(28, 31),
        phy: &[],
        speed: &[],
    },
    session::Config {
        port: Port::pcie(24, 27),
        phy: &[],
        speed: &[],
    },
    // Domain c
    session::Config {
        port: Port::pcie(68, 71),
        phy: &[],
        speed: &[],
    },
    session::Config {
        port: Port::pcie(64, 67),
        phy: &[],
        speed: &[],
    },
    session::Config {
        port: Port::pcie(76, 79),
        phy: &[],
        speed: &[],
    },
    session::Config {
        port: Port::pcie(72, 75),
        phy: &[],
        speed: &[],
    },
    // Domain e
    session::Config {
        port: Port::pcie(32, 47),
        phy: &[],
        speed: &[],
    },
    // Domain f
    session::Config {
        port: Port::pcie(0, 15),
        phy: &[],
        speed: &[],
    },
];

/// Per-root-bridge I/O sizes keyed by `(socket, df_ios_index, size)`,
/// excluding the primary's legacy `0..0x1000`. Bus `0x50` (S0 IOS 2) hosts both
/// the AST2600 BMC VGA (`50:03.3`) and Intel I350 (`50:03.4`), so it needs
/// `0x2000`. All 14 active/slot roots receive I/O space (exact 64 KiB total
/// with legacy); only unused `(0, 3)` (`0x40`) and `(1, 7)` (`0xb0`) get none.
/// Keying by `(socket, index)` keeps both 1P and 2P boots valid.
pub const IO_SIZES: [(u8, u8, u32); 14] = [
    (0, 4, 0x1000), // 0x00 (S0 primary + x16 slot)
    (0, 5, 0x1000), // 0x10 (S0 x16 slot)
    (0, 6, 0x1000), // 0x20 (S0 xHCI/AHCI)
    (0, 7, 0x1000), // 0x30 (S0 four x4)
    (0, 2, 0x2000), // 0x50 (S0 NVMe, AST2600 VGA, Intel I350)
    (0, 1, 0x1000), // 0x60 (S0 x16 slot)
    (0, 0, 0x1000), // 0x70 (S0 xHCI/AHCI, four x4)
    (1, 4, 0x1000), // 0x80 (S1 Intel E810)
    (1, 5, 0x1000), // 0x90 (S1 four x4)
    (1, 6, 0x1000), // 0xa0 (S1 xHCI/AHCI)
    (1, 3, 0x1000), // 0xc0 (S1 four x4)
    (1, 2, 0x1000), // 0xd0 (S1 M.2 NVMe)
    (1, 1, 0x1000), // 0xe0 (S1 x16 slot)
    (1, 0, 0x1000), // 0xf0 (S1 xHCI/AHCI, x16 slot)
];

/// Kunlun xHCI controllers enabled in `devicetree.cb`.
pub const USB: [bool; 2] = [true, true];

/// Architectural SP5 PCIe slot resets (`GPIO_26` = `PCIE_RST1_L`,
/// `GPIO_266` = `PCIE_RST0_L`), matching `fstart-board-msi-s4056`.
pub const PERST: [Perst; 2] = [
    Perst {
        pin: Pin(26),
        drive_strength: 2,
    },
    Perst {
        pin: Pin(266),
        drive_strength: 2,
    },
];

/// Open the eSPI I/O windows (`0x3f8/8`, `0xca2/4`, `0x80/1`) without resetting
/// the BMC's live eSPI link. Requires both COM1 and KCS decode so console,
/// early management, SMM sleep/SEL callbacks, and ACPI IPMI stay consistent.
pub fn console_decode(fch: &impl FchHw) -> Result<(), &'static str> {
    use fstart_driver_amd::{fch::lpc, window::Window};
    use tock_registers::interfaces::Readable;
    let raw_spi = fch.lpc().at(lpc::SPI_BASE_ADDRESS).get();
    if raw_spi == u32::MAX {
        return Err("turin2d: SPI BAR unreadable");
    }
    let spi = tock_registers::LocalRegisterCopy::<u32, lpc::SpiBase::Register>::new(raw_spi);
    let spi_base = spi.read(lpc::SpiBase::BASE) << lpc::SpiBase::BASE.shift;
    if spi_base == 0 || spi_base != SPI_BASE {
        return Err("turin2d: unexpected SPI BAR");
    }
    // SAFETY: SPI BAR was validated against the FCH's decoded UC window; BSP owns eSPI before console.
    let mut ctrl = unsafe { espi::Native::new(spi_base as usize) };
    espi::open_io_window(
        &mut ctrl,
        Generation::Tacoma,
        IoRange {
            base: crate::COM1_PORT,
            size: 8,
        },
    )
    .map_err(|_| "turin2d: COM1 eSPI decode failed")?;
    let _ = espi::open_io_window(
        &mut ctrl,
        Generation::Tacoma,
        IoRange {
            base: 0x80,
            size: 1,
        },
    );
    espi::open_io_window(
        &mut ctrl,
        Generation::Tacoma,
        IoRange {
            base: crate::KCS_PORT,
            size: 4,
        },
    )
    .map_err(|_| "turin2d: KCS eSPI decode failed")?;
    Ok(())
}

/// Only the onboard AST2600 VGA endpoint.
pub fn framebuffer(
    pci: &fstart_pci::PciEcam,
    timer: &dyn fstart_core::services::Timer,
) -> Option<fstart_core::services::FramebufferInfo> {
    use fstart_driver_aspeed::gfx;
    let mut candidates = pci.devices().filter(|&address| {
        pci.device(address).is_some_and(|device| {
            device.vendor_id() == gfx::ASPEED_VENDOR_ID
                && device.device_id() == gfx::AST_VGA_DEVICE_ID
                && device.read8(8) & 0xf0 == 0x50
        })
    });
    let Some(display) = candidates.next() else {
        fstart_log::warn!("turin2d: onboard AST2600 VGA not found; keeping serial");
        return None;
    };
    if candidates.next().is_some() {
        fstart_log::warn!("turin2d: ambiguous AST2600 VGA devices; keeping serial");
        return None;
    }
    // SAFETY: after PCI allocation, BSP-only before passing BARs to an OS.
    unsafe { gfx::initialize(pci, display, timer) }
        .map_err(|error| {
            fstart_log::warn!(
                "turin2d: native VGA unavailable ({}); keeping serial",
                error.name()
            );
        })
        .ok()
}
