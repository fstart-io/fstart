// SPDX-License-Identifier: MIT OR Apache-2.0
//! The board's wiring: the chassis SKU the BMC reports and its PCIe lanes
//! (fixed ports, and UBM connectors whose drives MPIO discovers), USB,
//! the PCIe slot resets, the console's Super I/O decode and the onboard
//! AST2600 display.

use fstart_driver_amd::{
    ccx::tsc::Tsc,
    dxio::{
        mpio::{Port, mailbox::Encoding, session},
        ubm::Connector,
    },
    fch::{
        FchHw,
        gpio::{Perst, Pin},
    },
};
use fstart_platform_amd::rs;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sku {
    Rau8,
    Rau8He,
    Rau12,
    Rau24,
}

fn sku(data: &[u8]) -> Option<Sku> {
    // request() already validates and strips the response framing and
    // completion code. Look for a complete known SKU, not one byte of
    // uninitialized reply storage. The OEM reply may contain a prefix.
    let mut matches = [
        (b"S4056X271RAU8-HE".as_slice(), Sku::Rau8He),
        (b"S4056X271RAU8".as_slice(), Sku::Rau8),
        (b"S4056X171RAU12".as_slice(), Sku::Rau12),
        (b"S4056X271RAU12".as_slice(), Sku::Rau12),
        (b"S4056X171RAU24".as_slice(), Sku::Rau24),
        (b"S4056X271RAU24".as_slice(), Sku::Rau24),
    ]
    .into_iter()
    .flat_map(|(name, sku)| {
        data.windows(name.len())
            .enumerate()
            .filter_map(move |(i, candidate)| {
                if candidate != name {
                    return None;
                }
                let term = data.get(i + name.len()).copied();
                matches!(term, None | Some(0 | b' ' | 0xff)).then_some(sku)
            })
    });
    let sku = matches.next()?;
    matches.next().is_none().then_some(sku)
}

/// Static board SMBIOS identity; enriched from the BMC's `MS-S378` FRU when
/// available.
pub const BASE_SMBIOS: fstart_acpi::smbios::SmbiosIdentity<'static> =
    fstart_acpi::smbios::SmbiosIdentity::new("MSI", "S4056");

/// Enrich [`BASE_SMBIOS`] with BMC FRU serials and system UUID when available.
pub fn smbios_identity<'a>(
    fru: Option<&'a fstart_driver_ipmi::fru::FruIdentity>,
) -> fstart_acpi::smbios::SmbiosIdentity<'a> {
    match fru {
        Some(fru) => fru.apply_to(BASE_SMBIOS),
        None => BASE_SMBIOS,
    }
}

/// Read the baseboard FRU (`MS-S378`) and system GUID over KCS. The lanes
/// follow the SKU it names ([`detect`]), so nothing overlaps with it here.
pub fn read_fru(timer: Tsc) -> Option<fstart_driver_ipmi::fru::FruIdentity> {
    // SAFETY: firmware runs alone before SMM and the OS; V241's KCS decode
    // is installed by the ABL. Do not touch a channel in use.
    let mut kcs =
        unsafe { fstart_driver_ipmi::kcs::Kcs::new(crate::KCS_PORT, crate::KCS_SPACING, timer) }
            .with_poll_budget(50_000);
    if !kcs.idle() {
        return None;
    }
    fstart_core::task::block_on(fstart_driver_ipmi::fru::FruIdentity::read_system(
        &mut kcs,
        Some("MS-S378"),
    ))
}

/// MSI's OEM request for the chassis SKU (the vendor's MPIO topology
/// builder, ES378AMS V241 Turin `75d50081`): NetFn 28h, command 23h,
/// selector 10h; the reply holds the SKU's part number.
const SKU_NETFN: u8 = 0x28;
const SKU_COMMAND: u8 = 0x23;
const SKU_SELECTOR: u8 = 0x10;

/// The chassis SKU: from the BMC's OEM reply, else from its FRU's product
/// part number.
pub fn detect(
    timer: Tsc,
    fru: Option<&fstart_driver_ipmi::fru::FruIdentity>,
) -> Result<Sku, &'static str> {
    // SAFETY: firmware runs alone before SMM and the OS; V241's KCS decode
    // is installed by the ABL. Do not touch a channel in use.
    let mut kcs =
        unsafe { fstart_driver_ipmi::kcs::Kcs::new(crate::KCS_PORT, crate::KCS_SPACING, timer) }
            .with_poll_budget(5_000);
    let mut data = [0; 0x21];
    if kcs.idle()
        && let Ok(reply) = kcs.request(SKU_NETFN, SKU_COMMAND, &[SKU_SELECTOR], &mut data)
        && let Some(found) = sku(reply)
    {
        return Ok(found);
    }
    if let Some(fru) = fru
        && let Some(found) = sku(fru.product_part_number.as_str().as_bytes())
    {
        fstart_log::info!(
            "S4056: SKU from BMC FRU part number {}",
            fru.product_part_number.as_str()
        );
        return Ok(found);
    }
    Err("unknown MSI BMC SKU")
}

/// Lane order of the fixed rows, independent of the MPIO wire ABI. The
/// BMC link (134/135 depending on APCB mask) is left to the ABL. No UBM
/// ports are advertised by this initial native PCIe configuration.
pub fn ports(sku: Sku) -> heapless::Vec<session::Config<'static>, 7> {
    let extra: &[(u8, u8)] = match sku {
        Sku::Rau24 => &[],
        Sku::Rau8 | Sku::Rau12 => &[(32, 47), (16, 31)],
        Sku::Rau8He => &[(32, 47), (16, 31), (64, 79)],
    };
    [(0, 15), (48, 63), (128, 129), (130, 131)]
        .into_iter()
        .chain(extra.iter().copied())
        .map(|(start, end)| session::Config {
            port: Port::pcie(start, end),
            phy: &[],
            speed: &[],
        })
        .collect()
}

/// V241 Brh fixed row order: static M.2 first, then SKU-specific ports.
pub fn turin_ports(sku: Sku) -> heapless::Vec<session::Config<'static>, 7> {
    let mut rows = ports(sku);
    rows[..4].rotate_left(2);
    rows
}

/// V241 OEM HFC order and mux channels. Keep the donor's repeated wire
/// StartLane property on RAU12 mux 70h/3 and 71h/1, independently of the
/// engine lane intervals 72–79 and 120–127 used to place the DFCs.
pub fn ubm_connectors(sku: Sku) -> heapless::Vec<Connector, 12> {
    let rows: &[(u8, u16, u8, u8)] = match sku {
        Sku::Rau8 => &[
            (96, 12, 0x70, 0),
            (104, 12, 0x70, 1),
            (64, 8, 0x70, 2),
            (72, 8, 0x70, 3),
        ],
        Sku::Rau8He => &[
            (112, 4, 0x71, 0),
            (120, 4, 0x71, 1),
            (80, 8, 0x71, 2),
            (88, 8, 0x71, 3),
        ],
        Sku::Rau12 => &[
            (96, 12, 0x70, 0),
            (104, 12, 0x70, 1),
            (64, 8, 0x70, 2),
            (72, 8, 0x70, 3),
            (112, 4, 0x71, 0),
            (120, 4, 0x71, 1),
        ],
        Sku::Rau24 => &[
            (96, 16, 0x70, 0),
            (104, 16, 0x70, 1),
            (64, 8, 0x70, 2),
            (72, 8, 0x70, 3),
            (112, 0, 0x71, 0),
            (120, 0, 0x71, 1),
            (80, 8, 0x71, 2),
            (88, 8, 0x71, 3),
            (32, 16, 0x72, 0),
            (40, 16, 0x72, 1),
            (16, 0, 0x72, 3),
            (24, 0, 0x72, 2),
        ],
    };
    rows.iter()
        .map(|&(first, slot, mux, channel)| Connector {
            first,
            wire_first: match (sku, first) {
                (Sku::Rau12, 72 | 120) => Some(first - 8),
                _ => None,
            },
            width: 8,
            slot,
            mux,
            channel,
        })
        .collect()
}

/// The fixed ports and UBM connectors of the board's SKU, in the order
/// the SoC's vendor firmware has them.
pub type LanePlan = (
    heapless::Vec<session::Config<'static>, 7>,
    heapless::Vec<Connector, 12>,
);

/// The lanes of the SKU the BMC reports ([`detect`]), for Turin's flow
/// (`turin`) or Genoa's.
pub fn lane_plan(
    turin: bool,
    timer: Tsc,
    fru: Option<&fstart_driver_ipmi::fru::FruIdentity>,
) -> Result<LanePlan, &'static str> {
    let sku = detect(timer, fru)?;
    let fixed = if turin { turin_ports(sku) } else { ports(sku) };
    Ok((fixed, ubm_connectors(sku)))
}

/// Two FCH0 xHCIs; controller 1 includes the BMC's USB virtual media.
/// S4056 block diagram and V241 Turin APCB enable USB0/1, not USB2/3.
pub const USB: [bool; 2] = [true, true];

/// V241 writes C40000h through the FCH GPIO block at +1568h and +1228h.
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

/// The board's configuration of Genoa.
pub fn rs_config() -> rs::Config {
    rs::Config {
        gpio: &[],
        nbio: fstart_driver_amd::nbio::rs::Policy {
            clock_gating: true,
            syshub_clock_gating: false,
            tph_completer: true,
        },
        ccx: fstart_driver_amd::ccx::rs::Policy {
            disarm_wdt: true,
            ..Default::default()
        },
        mpio: rs::Mpio {
            psp_vetting: true,
            encoding: Encoding::Retained,
            required: heapless::Vec::new(),
            psp_trained: &[(134, 134)],
            perst: &PERST,
        },
        usb: rs::Usb::Retained(USB),
        reset_on_sync_flood: true,
        sync_flood_to_apml: true,
        spread_spectrum: false,
        display: Some(134),
        legacy_devices: true,
        memory_channels: 0xfff,
        max_dimm_mib: 256 * 1024,
        einj: false,
    }
}

/// Before the console: the LPC bridge on, the Super I/O and COM1 decodes,
/// and the AST2600's SUART1 at COM1. Only its base is set: the BMC keeps
/// its interrupt and routing (the vendor's Genoa Ast2600PeiInit programs
/// COM1 and leaves its IRQ), and no other logical device changes owner.
pub fn console_decode(fch: &impl FchHw) {
    use fstart_driver_amd::{
        fch::{acpimmio, lpc},
        window::Window,
    };
    use fstart_driver_superio::{SuperIoConfig, aspeed_ast2400, aspeed_ast2600};
    use tock_registers::interfaces::ReadWriteable;
    fch.acpi()
        .at(acpimmio::PM_LPC_GATING)
        .modify(acpimmio::LpcGating::LPC_ENABLE::SET);
    lpc::enable_super_io(fch, true, false);
    lpc::enable_io_decode(fch, lpc::IoPortDecode::SERIAL0::SET);
    if let Ok(sio) =
        aspeed_ast2400::Ast2400::new_at_base(SuperIoConfig::default(), aspeed_ast2600::CONFIG_PORT)
    {
        sio.relocate_uart(aspeed_ast2400::SUART1, crate::COM1_PORT);
    }
}

/// Only the board's native AST VGA endpoint, never an add-in GPU or ROM.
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
        fstart_log::warn!("S4056: onboard AST2600 VGA not found; keeping serial");
        return None;
    };
    if candidates.next().is_some() {
        fstart_log::warn!("S4056: ambiguous AST2600 VGA devices; keeping serial");
        return None;
    }
    // SAFETY: after PCI allocation, BSP-only before passing the BARs to an OS.
    unsafe { gfx::initialize(pci, display, timer) }
        .map_err(|error| {
            fstart_log::warn!(
                "S4056: native VGA unavailable ({}); keeping serial",
                error.name()
            );
        })
        .ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn board_id_must_be_complete_and_unambiguous() {
        assert_eq!(sku(b"\x10S4056X171RAU12\0"), Some(Sku::Rau12));
        assert_eq!(sku(b"S4056X271RAU24"), Some(Sku::Rau24));
        assert_eq!(sku(b"S4056X271RAU8-HE\0"), Some(Sku::Rau8He));
        assert_eq!(sku(b"S4056X271RAU8-H"), None);
        assert_eq!(sku(b"S4056X171RAU12 S4056X271RAU8\0"), None);
        assert_eq!(sku(b"S4056X171RAU"), None);
    }
    #[test]
    fn turin_hfc_geometry_matches_all_v241_skus() {
        for (sku, lanes) in [
            (Sku::Rau8, &[96, 104, 64, 72][..]),
            (Sku::Rau8He, &[112, 120, 80, 88]),
            (Sku::Rau12, &[96, 104, 64, 72, 112, 120]),
            (
                Sku::Rau24,
                &[96, 104, 64, 72, 112, 120, 80, 88, 32, 40, 16, 24],
            ),
        ] {
            let connectors = ubm_connectors(sku);
            assert!(connectors.iter().map(|c| c.first).eq(lanes.iter().copied()));
            let fixed = turin_ports(sku);
            assert!(
                fixed
                    .iter()
                    .take(4)
                    .map(|r| r.port.start)
                    .eq([128, 130, 0, 48])
            );
            assert!(fixed.iter().all(|r| {
                connectors
                    .iter()
                    .all(|c| r.port.end < c.first || r.port.start >= c.first + c.width)
            }));
            assert!(connectors.iter().all(|c| c.encode().is_some()));
        }
        let rau12 = ubm_connectors(Sku::Rau12);
        assert_eq!(
            rau12[3].encode().unwrap(),
            [0, 0, 0x80, 64, 0xff, 0xff, 0, 8, 0x70, 3, 0, 0]
        );
        assert_eq!(
            rau12[5].encode().unwrap(),
            [0, 0, 0x80, 112, 0xff, 0xff, 0, 4, 0x71, 1, 0, 0]
        );
    }

    #[test]
    fn fixed_ports_never_use_ubm_or_bmc_lanes() {
        for sku in [Sku::Rau8, Sku::Rau8He, Sku::Rau12, Sku::Rau24] {
            let rows = ports(sku);
            assert!(rows.iter().all(|row| row.port.end <= 131));
            assert_eq!(
                rows.len(),
                match sku {
                    Sku::Rau8 | Sku::Rau12 => 6,
                    Sku::Rau8He => 7,
                    Sku::Rau24 => 4,
                }
            );
        }
    }
}
