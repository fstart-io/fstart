//! PCH function enable/hide and the per-device ramstage init (coreboot
//! `pch.c`, `pcie.c`, `sata.c`, `usb_ehci.c`, `usb_xhci.c`, `azalia.c`).

use super::regs::{EHCI_HCSPARAMS, FD, SIR_54, SIR_68, SIR_78, VCTL};
use super::*;
use crate::southbridge::ahci;
use crate::southbridge::hda::{CodecMask, HdaController};
use fstart_arch::x86::Udelay;
use fstart_core::mmio::{BarReg, MmioWindow};

use fstart_pci::{
    PCI_CAP_ID_PCIE, PCI_CMD_BUS_MASTER as CMD_MASTER, PCI_CMD_IO as CMD_IO,
    PCI_CMD_MEMORY as CMD_MEMORY, PCI_COMMAND, PCI_EXP_FLAGS, PCI_EXP_LNKCAP, PCI_EXP_LNKCTL,
    PCI_EXP_SLTCAP, PCI_EXP_SLTSTA, PCI_INTERRUPT_LINE, PCI_INTERRUPT_PIN,
};

/// SERR# enable.
const CMD_SERR: u16 = 1 << 8;
const PCI_EXP_FLAGS_SLOT: u16 = 1 << 8;
const PCI_EXP_LNKCTL_LD: u32 = 1 << 4;
const PCI_EXP_SLTSTA_PDS: u16 = 1 << 6;
const EHCI_HCSPARAMS_REG: BarReg<u32, EHCI_HCSPARAMS::Register> = BarReg::new(0x04);

/// Root Port Function Number and Hide register (`RCBA + 0x0404`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Rpfn(u32);

impl Rpfn {
    const fn is_hidden(self, port: RootPort) -> bool {
        (self.0 & (1 << (port.number() * 4 + 3))) != 0
    }

    const fn function(self, port: RootPort) -> u8 {
        ((self.0 >> (port.number() * 4)) & 7) as u8
    }

    fn hide(&mut self, port: RootPort) {
        self.0 |= 1 << (port.number() * 4 + 3);
    }

    fn set_function(&mut self, port: RootPort, func: u8) {
        let shift = port.number() * 4;
        self.0 = (self.0 & !(7 << shift)) | (u32::from(func & 7) << shift);
    }

    fn swap_functions(&mut self, a: RootPort, b: RootPort) {
        let func_a = self.function(a);
        let func_b = self.function(b);
        self.set_function(a, func_b);
        self.set_function(b, func_a);
    }

    fn port_functions(self, enabled: &[bool; 8]) -> [Option<u8>; 8] {
        core::array::from_fn(|i| enabled[i].then(|| self.function(RootPort::ALL[i])))
    }

    const fn raw(self) -> u32 {
        self.0
    }
}

impl IntelBd82x6x {
    /// coreboot `pch_hide_devfn`.
    fn hide(&self, dev: u8, func: u8) {
        let r = self.rcba();
        match (dev, func) {
            (0x14, 0) if self.pch_type() == Some(PchType::PantherPoint) => {
                r.fd.modify(FD::XHCI::SET)
            }
            (0x16, 0) => r.fd2.modify(FD2::MEI1::SET),
            (0x16, 1) => r.fd2.modify(FD2::MEI2::SET),
            (0x16, 2) => r.fd2.modify(FD2::IDER::SET),
            (0x16, 3) => r.fd2.modify(FD2::KT::SET),
            (0x1a, 0) => r.fd.modify(FD::EHCI2::SET),
            (0x1b, 0) => r.fd.modify(FD::HDA::SET),
            (0x1c, port) => {
                let mask = r.fd.read(FD::PCIE) | (1 << u32::from(port));
                r.fd.modify(FD::PCIE.val(mask));
            }
            (0x1d, 0) => r.fd.modify(FD::EHCI1::SET),
            (0x1e, 0) => r.fd.modify(FD::P2P::SET),
            (0x1f, 2) => r.fd.modify(FD::SATA1::SET),
            (0x1f, 3) => r.fd.modify(FD::SMBUS::SET),
            (0x1f, 5) => r.fd.modify(FD::SATA2::SET),
            (0x1f, 6) => r.fd.modify(FD::THERMAL::SET),
            // GbE goes through BUC in early init.
            _ => {}
        }
    }

    /// coreboot `pch_enable` for a function outside the root ports.
    fn enable_function(&self, dev: u8, func: u8, enabled: bool) {
        let pci = EcamDevice::new(0, dev, func);
        if !enabled {
            if pci.is_present() {
                pci.and16(PCI_COMMAND, !(CMD_MASTER | CMD_MEMORY | CMD_IO));
            }
            self.hide(dev, func);
        } else if pci.is_present() {
            pci.or16(PCI_COMMAND, CMD_SERR);
        }
    }

    fn enable_pch_function(&self, function: PchFunction) {
        let (dev, func) = fstart_pci::devfn_parts(function.devfn());
        self.enable_function(dev, func, self.config.enabled(function));
    }

    /// coreboot `check_device_present`: in-band presence through the slot
    /// status; empty fixed ports are parked and disabled. Returns whether
    /// `port` remains enabled.
    fn pcie_check_present(&self, port: RootPort, initially_enabled: bool) -> bool {
        let pci = EcamDevice::new(0, 0x1c, port.number());
        let Some(cap) = pci.find_capability(PCI_CAP_ID_PCIE) else {
            return initially_enabled;
        };
        pci.or16(cap + PCI_EXP_FLAGS, PCI_EXP_FLAGS_SLOT);
        let hotplug = self.config.pcie_ports[port.index()].hotplug;
        let present = pci.read16(cap + PCI_EXP_SLTSTA) & PCI_EXP_SLTSTA_PDS != 0;
        fstart_log::debug!(
            "bd82x6x: RP{} {} downstream device",
            port.number() + 1,
            if present { "found a" } else { "no" }
        );
        if !present && !hotplug {
            pci.or32(0x338, 1 << 26);
            fstart_arch::x86::wait_us(50_000, || pci.read32(0x328) & (0x1f << 23) == 0);
            false
        } else {
            if present && !hotplug && !initially_enabled {
                pci.or32(cap + PCI_EXP_LNKCTL, PCI_EXP_LNKCTL_LD);
            }
            initially_enabled
        }
    }

    /// coreboot `pch_pcie_pm_early`. Returns `true` if `slot_number` was
    /// assigned to an external slot.
    fn pcie_pm_early(&self, port: RootPort, slot_number: u32) -> bool {
        let pci = EcamDevice::new(0, 0x1c, port.number());
        let rpc = self.rcba().rpc.get();
        let width = |config: u32| match config & 3 {
            3 => 4,
            1 | 2 => 2,
            _ => 1,
        };
        let (p0, p4) = (width(rpc), width(rpc >> 2));
        let mut power_limit = 10u32;
        let mut e1 = pci.read8(0xe1);
        match port.number() {
            0 | 4 => {
                let lanes = if port == RootPort::Rp0 { p0 } else { p4 };
                power_limit = match lanes {
                    4 => 40,
                    2 => 20,
                    _ => 10,
                };
                e1 |= 0x3f;
            }
            1 if p0 == 1 => e1 |= 3,
            2 | 3 if p0 <= 2 => e1 |= 3,
            5 if p4 == 1 => e1 |= 3,
            6 | 7 if p4 <= 2 => e1 |= 3,
            _ => {}
        }
        pci.write8(0xe1, e1);
        pci.or32(0xe8, 1);
        // Native PME: no PME# SCI.
        pci.modify32(0xd8, !(1 << 17 | 1 << 31), 1 << 16 | 1 << 15);
        let Some(cap) = pci.find_capability(PCI_CAP_ID_PCIE) else {
            return false;
        };
        let l1_exit = if self.rcba().cir9.get() & 1 << 16 != 0 {
            4
        } else {
            2
        };
        pci.modify32(cap + PCI_EXP_LNKCAP, !(7 << 15), l1_exit << 15);
        let policy = self.config.pcie_ports[port.index()];
        let mut sltcap = pci.read32(cap + PCI_EXP_SLTCAP);
        // HPS | HPC.
        if policy.hotplug {
            sltcap |= 1 << 5 | 1 << 6;
        } else {
            sltcap &= !(1 << 5 | 1 << 6);
        }
        // Slot power scale/limit and physical slot number.
        sltcap &= !(3 << 15 | 0xff << 7 | 0x1fff << 19);
        let slot_assigned = !policy.onboard;
        if slot_assigned {
            sltcap |= power_limit << 7 | slot_number << 19;
        }
        pci.write32(cap + PCI_EXP_SLTCAP, sltcap);
        slot_assigned
    }

    /// coreboot `pch_pcie_enable` over all root ports (devicetree order):
    /// presence, power saving for disabled sets, coalescing and RPFN.
    fn enable_root_ports(&mut self) {
        let ports = self.root_ports();
        let mut rpfn = Rpfn(self.rcba().rpfn.get());
        let mut coalesce = self.config.pcie_port_coalesce;
        let mut slot_number = 1u32;
        let mut enabled_map: [bool; 8] = core::array::from_fn(|i| {
            self.config
                .enabled(PchFunction::PcieRootPort(RootPort::ALL[i]))
        });
        for port in RootPort::ALL {
            let pci = EcamDevice::new(0, 0x1c, port.number());
            if port.number() >= ports || !pci.is_present() {
                enabled_map[port.index()] = false;
                continue;
            }
            let enabled = self.pcie_check_present(port, enabled_map[port.index()]);
            enabled_map[port.index()] = enabled;
            if port == RootPort::Rp0 && !enabled {
                coalesce = true;
            }
            if !enabled {
                if matches!(port, RootPort::Rp0 | RootPort::Rp4) {
                    let set = port.index()..port.index() + 4;
                    if self.silicon_supported(PchType::CougarPoint, PCH_STEP_B1)
                        && !enabled_map[set].iter().any(|on| *on)
                    {
                        pci.or8(0xe2, 1);
                    }
                    // Clock gating of the shared resources.
                    pci.write8(0xe1, 0x3c);
                }
                pci.and16(PCI_COMMAND, !(CMD_MASTER | CMD_MEMORY | CMD_IO));
                rpfn.hide(port);
                self.hide(0x1c, port.number());
            } else {
                // coreboot `pch_pcie_pm_early` runs from the port's enable.
                if self.pcie_pm_early(port, slot_number) {
                    slot_number += 1;
                }
                if coalesce
                    && let Some(lower) = RootPort::ALL[..port.index()]
                        .iter()
                        .copied()
                        .find(|&candidate| rpfn.is_hidden(candidate))
                {
                    fstart_log::debug!(
                        "bd82x6x: remap PCIe function {} to {}",
                        port.number(),
                        lower.number()
                    );
                    rpfn.swap_functions(port, lower);
                }
                pci.or16(PCI_COMMAND, CMD_SERR);
            }
        }
        if coalesce {
            fstart_log::info!("bd82x6x: PCIe root port coalescing is enabled");
        }
        self.rcba().rpfn.set(rpfn.raw());
        // coreboot `pch_pcie_devicetree_update`: what the board says of a
        // physical port now belongs to its function number, so ACPI's
        // `RP01..RP08` and SMBIOS name the enumerated functions.
        let functions = rpfn.port_functions(&enabled_map);
        let mut hotplug_by_function = [false; 8];
        for (port, function) in functions.iter().enumerate() {
            if let Some(function) = function {
                hotplug_by_function[usize::from(*function)] = self.config.pcie_ports[port].hotplug;
            }
        }
        self.pcie_ports = PortMapping {
            functions,
            hotplug_by_function,
        };
    }

    /// coreboot chip `enable_dev` over the PCH functions, before
    /// enumeration: function disable, root ports, SATA port map, the PCH
    /// display BDF, and the EHCI subsystem-ID unlock.
    pub(super) fn enable_devices(&mut self) {
        // pch_lpc_enable: PCH display port.
        let r = self.rcba();
        r.dispbdf.set(0x0010);
        r.fd2.modify(FD2::DBDF::SET);
        for function in [
            PchFunction::Xhci,
            PchFunction::Mei1,
            PchFunction::Mei2,
            PchFunction::Ider,
            PchFunction::Kt,
            PchFunction::Gbe,
            PchFunction::Ehci2,
            PchFunction::Hda,
        ] {
            self.enable_pch_function(function);
        }
        self.enable_root_ports();
        self.enable_pch_function(PchFunction::Ehci1);
        self.enable_pch_function(PchFunction::PciBridge);
        self.enable_function(0x1f, 0, true);
        for function in [
            PchFunction::Sata1,
            PchFunction::Smbus,
            PchFunction::Sata2,
            PchFunction::Thermal,
        ] {
            self.enable_pch_function(function);
        }
        if let Some(sata) = self.config.sata {
            // sata_enable: port map and AHCI select.
            let map = 0x0060 | u16::from(sata.ports ^ 0x3f) << 8;
            EcamDevice::from_devfn(0, dev::SATA1).write16(0x90, map);
        }
        // The EHCI subsystem IDs are written by the generic PCI pass with
        // the access-control write enable (coreboot `usb_ehci_set_subsystem`).
        for dev in [0x1d, 0x1a] {
            let ehci = EcamDevice::new(0, dev, 0);
            if ehci.is_present() {
                ehci.or8(0x80, 1);
            }
        }
    }

    /// coreboot PCIe `pci_init` and `pch_pcie_pm_late` per enabled port.
    pub(super) fn pcie_init(&self) {
        let rpfn = Rpfn(self.rcba().rpfn.get());
        for slot in RootPort::ALL {
            let func = slot.number();
            let pci = EcamDevice::new(0, 0x1c, func);
            if !pci.is_present() {
                continue;
            }
            let hotplug = self.pcie_ports.is_hotplug_function(func);
            pci.or16(PCI_COMMAND, CMD_MASTER);
            pci.write8(0x0c, 0x10);
            // Bridge control: no parity error response.
            pci.and16(0x3e, !1);
            pci.write16(0x06, pci.read16(0x06));
            pci.write16(0x1e, pci.read16(0x1e));
            if hotplug {
                pci.or32(0xd8, 1 << 30);
            }
            // pch_pcie_pm_late.
            pci.write32(0x314, 0x743a_361b);
            pci.modify32(0x318, 0x0000_ffff, 0x1414_0000);
            pci.or32(0x324, 1 << 5);
            pci.modify32(0x330, !0xff, 0x40);
            pci.modify32(0x33c, 0xff00_0000, 0x0085_4c74);
            pci.or32(0xd4, 1 << 1);
            // The ASPM override follows the port's physical number.
            let physical = RootPort::ALL
                .into_iter()
                .find(|&port| rpfn.function(port) == func)
                .unwrap_or(slot);
            let aspm = match self.config.pcie_ports[physical.index()].aspm {
                Some(override_aspm) => {
                    let bits = u32::from(override_aspm as u8);
                    pci.or32(0xd4, bits << 2 | 1 << 4);
                    bits
                }
                None => pci.read32(0x50) & 3,
            };
            if aspm == u32::from(PcieAspm::L0sL1 as u8) {
                pci.or32(0xe8, 1 << 1);
            }
        }
    }

    /// coreboot `sata_init`.
    pub(super) fn sata_init(&self, sata: &SataConfig) {
        let pci = EcamDevice::from_devfn(0, dev::SATA1);
        if !pci.is_present() {
            return;
        }
        const IDE_DECODE_ENABLE: u16 = 1 << 15;
        let map = u16::from(sata.ports);
        pci.write16(PCI_COMMAND, CMD_MASTER | CMD_MEMORY | CMD_IO);
        pci.write16(0x40, IDE_DECODE_ENABLE);
        pci.write16(0x42, IDE_DECODE_ENABLE);
        pci.write16(0x92, (pci.read16(0x92) & !0x3f) | 0x8000 | map);
        pci.write32(0x94, u32::from(sata.ports ^ 0x3f) << 24 | 0x183);
        match pci.memory_bar(0x24) {
            Some(abar) if abar != 0 => ahci_init(abar as usize, sata),
            _ => fstart_log::error!("bd82x6x: SATA ABAR is unassigned"),
        }
        if let Some(tx) = sata.port0_gen3_tx {
            self.iobp_update(SATA_IOBP_SP0G3IR, 0, tx);
        }
        if let Some(tx) = sata.port1_gen3_tx {
            self.iobp_update(SATA_IOBP_SP1G3IR, 0, tx);
        }
        // SAFETY: `pci` is the present, exclusively owned PCH SATA function.
        let sir = |idx| unsafe { ahci::sir::<()>(pci, idx) };
        sir(0x04).set(0x0000_1600);
        sir(0x28).set(0x0a00_0033);
        unsafe { ahci::sir::<SIR_54::Register>(pci, 0x54) }.modify(SIR_54::LOW.val(0x0055_55aa));
        sir(0x64).set(0xcccc_8484);
        unsafe { ahci::sir::<SIR_68::Register>(pci, 0x68) }.modify(SIR_68::LOW.val(0xcccc));
        unsafe { ahci::sir::<SIR_78::Register>(pci, 0x78) }.modify(SIR_78::HIGH.val(0x8888));
        sir(0x84).set(0x001c_7000);
        sir(0x88).set(0x8833_8822);
        sir(0xa0).set(0x001c_7000);
        sir(0xc4).set(0x0c0c_0c0c);
        sir(0xc8).set(0x0c0c_0c0c);
        sir(0xd4).set(0x1000_0000);
        self.iobp_update(0xea00_4001, 0x3fff_ffff, 0xc000_0000);
        self.iobp_update(0xea00_408a, 0xffff_fcff, 0x0000_0100);
        pci.modify32(
            0x98,
            !(1 << 16 | 0x3f << 7 | 3 << 5 | 3 << 3),
            1 << 24 | 1 << 22 | 1 << 20 | 1 << 19 | 1 << 18 | 1 << 14 | 0x04 << 7 | 1 << 3,
        );
        self.iobp_update(0xea00_7f07, !0, 1 << 31);
        self.iobp_update(0xea00_4000, !0, 1 << 7);
    }

    /// coreboot `usb_ehci_init` (native raminit) and `usb_xhci_init`.
    pub(super) fn usb_init(&self) {
        let r = self.rcba();
        for dev in [0x1d, 0x1a] {
            let pci = EcamDevice::new(0, dev, 0);
            if !pci.is_present() {
                continue;
            }
            r.rmhwkctl.set(r.rmhwkctl.get() | 0x22);
            // EHCIIR1 clears [10:9] and sets [28,18,4]; EHCIIR2 sets
            // [29,11,10,8,5] (no bit 19).
            pci.modify32(0x84, !0x600, 0x1004_0010);
            pci.or32(0x88, 0x2000_0d20);
            pci.or32(0xf4, 1 << 31);
            pci.modify32(0xf4, !(1 << 22), 1 << 23);
            pci.and32(0xf4, !(1 << 31));
            pci.or32(0xfc, 1 << 17);
            pci.or16(PCI_COMMAND, CMD_MASTER);
            // With the access-control write enable set in enable_devices:
            // the HCSPARAMS port routing rules.
            if let Some(bar) = pci.memory_bar(0x10).filter(|bar| *bar != 0) {
                // SAFETY: BAR0 is the EHCI register window enumeration assigned.
                let ehci = unsafe { MmioWindow::new(bar as usize, 0x20) };
                // N_CC = 0, N_PORTS = 2 (USBR disabled on both controllers).
                ehci.reg(EHCI_HCSPARAMS_REG)
                    .modify(EHCI_HCSPARAMS::N_CC.val(0) + EHCI_HCSPARAMS::N_PORTS.val(2));
            }
            pci.and8(0x80, !1);
        }
        let xhci = EcamDevice::from_devfn(0, dev::XHCI);
        if self.config.enabled(PchFunction::Xhci) && xhci.is_present() {
            xhci.write32(0xc0, r.usbocm1.get());
            // Byte write to 0x44, OR 0x17 to 0x50.
            xhci.write8(0x44, (xhci.read8(0x44) & !0x07) | 0x39);
            xhci.or32(0x50, 0x17);
            // Fuse-gate USB2PRM/USB3PRM via 0xe0[1:0].
            let fuse_mask = match xhci.read32(0xe0) & 3 {
                2 => 0x3,
                3 => 0x0,
                _ => 0xf,
            };
            xhci.modify32(0xd4, !0xf, self.config.xhci_switchable_ports & fuse_mask);
            xhci.modify32(0xdc, !0xf, self.config.superspeed_capable_ports & fuse_mask);
            // Lock OC config via 0x44[31] on B0+, else 0x40[30].
            let is_b0_plus = self.silicon_supported(PchType::PantherPoint, PCH_STEP_B0);
            if is_b0_plus {
                xhci.or32(0x44, 1 << 31);
            }
            let lock = if is_b0_plus {
                1 << 31
            } else {
                1 << 31 | 1 << 30
            };
            xhci.modify32(
                0x40,
                !(1 << 23 | 1 << 21 | 1 << 20),
                1 << 19 | 1 << 18 | 1 << 17 | 1 << 10 | 1 << 9 | 1 << 8 | lock,
            );
        }
    }

    /// HD Audio (00:1b.0): the DMI virtual channel, the HDMI codec link,
    /// codec discovery and the board's verb tables.
    pub(super) fn hda_init(&self) {
        let pci = EcamDevice::new(0, 0x1b, 0);
        if !pci.is_present() {
            return;
        }
        let Some(base) = pci.memory_bar(0x10).filter(|bar| *bar != 0) else {
            fstart_log::error!("bd82x6x: HDA BAR0 is unassigned");
            return;
        };
        // CPT Server/WS (0x1c52/1c54/1c56) use CIR31, VCi ID 2, and clear
        // NSNPEN; all others use V1CTL, VCi ID 1, and set NSNPEN.
        let r = self.rcba();
        let server_ws_cpt = matches!(self.device_id(), 0x1c52 | 0x1c54 | 0x1c56);
        let vc_ctl = if server_ws_cpt {
            r.cir31.extract()
        } else {
            r.v1ctl.extract()
        };
        if vc_ctl.is_set(VCTL::ENABLE) {
            let vci_id = if server_ws_cpt { 2 << 24 } else { 1 << 24 };
            pci.modify32(0x120, 0xf8ff_ff01, vci_id | (vc_ctl.get() & 0xfe));
            if server_ws_cpt {
                pci.and16(0x78, !(1 << 11));
            } else {
                pci.or16(0x78, 1 << 11);
            }
        }
        pci.and32(0x114, !0xfe);
        pci.or32(0x120, 1 << 31);
        // HDMI codec.
        pci.or32(0xc4, 1 << 1);
        pci.or8(0x43, 1 << 6);
        pci.or32(0xc4, 1 << 13);
        pci.or32(0xc4, 1 << 10);
        pci.and32(0xd0, !(1 << 31));
        if pci.device_id() == 0x1e20 {
            pci.or32(0xc4, 1 << 17);
        }
        pci.or16(PCI_COMMAND, CMD_MASTER);
        pci.write8(0x3c, 0x0a);
        // SAFETY: BAR0 as PCI enumeration assigned it. Enumeration enabled
        // its memory decode too.
        let window = unsafe { crate::southbridge::hda::bar0_window(base) };
        let Some(controller) = window.and_then(HdaController::new) else {
            fstart_log::error!("bd82x6x: HDA BAR0 is not addressable");
            return;
        };
        let _ = controller.exit_reset(&mut Udelay);
        fstart_arch::udelay(1000);
        // Azalia mode; no docking.
        pci.or8(0x40, 1);
        pci.and8(0x4d, !(1 << 7));
        let codecs = controller
            .detect_codecs(CodecMask::ALL, &mut Udelay)
            .unwrap_or_default();
        if !codecs.is_empty() {
            if let Some(hda) = self.config.hda.as_ref() {
                let programmed = controller.program_verb_tables(hda, codecs, &mut Udelay);
                fstart_log::info!(
                    "bd82x6x: HDA codec mask {:#x}, {} verb tables",
                    codecs.bits(),
                    programmed
                );
            }
        } else {
            let _ = controller.enter_reset(&mut Udelay);
        }
        pci.and8_or8(0x43, !0x07, 1 << 2 | 1);
    }

    /// coreboot `pch_pirq_init` tail: every enabled function on bus 0 with an
    /// interrupt pin reports IRQ 11.
    pub(super) fn write_interrupt_lines(&self) {
        // D30:F0 secondary latency timer = 0x20.
        if self.config.enabled(PchFunction::PciBridge) {
            let p2p = EcamDevice::new(0, 0x1e, 0);
            if p2p.is_present() {
                p2p.write8(0x1b, 0x20);
            }
        }
        for dev in 0..32u8 {
            for func in 0..8u8 {
                let pci = EcamDevice::new(0, dev, func);
                if !pci.is_present() {
                    if func == 0 {
                        break;
                    }
                    continue;
                }
                if pci.read8(PCI_INTERRUPT_PIN) != 0 {
                    pci.write8(PCI_INTERRUPT_LINE, 11);
                }
                if func == 0 && !pci.is_multifunction() {
                    break;
                }
            }
        }
    }
}

/// The AHCI half of `sata_init`.
fn ahci_init(abar: usize, sata: &SataConfig) {
    use crate::southbridge::ahci::{AhciRegs, CAP, GHC, PXCMD};
    // SAFETY: ABAR is the controller's assigned and decoded MMIO window.
    let hba = unsafe { &*(abar as *const AhciRegs) };
    hba.ghc.modify(GHC::AE::SET);
    let mut cap = hba.cap.extract();
    cap.modify(
        CAP::PSC::SET
            + CAP::SSC::SET
            + CAP::SALP::SET
            + CAP::SSS::CLEAR
            + CAP::SXS::CLEAR
            + CAP::EMS::CLEAR
            + CAP::PMS::CLEAR,
    );
    if let Some(speed) = sata.interface_speed {
        cap.modify(CAP::ISS.val(u32::from(speed as u8)));
    }
    hba.cap.set(cap.get());
    hba.pi.set(u32::from(sata.ports));
    // Read back twice so the write-once value latches.
    let _ = hba.pi.get();
    let _ = hba.pi.get();
    hba.cap2.set(hba.cap2.get() & !2);
    hba.vsp.set(hba.vsp.get() & !5);
    for (index, port) in hba.ports.iter().enumerate() {
        let mut cmd = port.cmd.extract();
        if sata.hotplug_ports & 1 << index != 0 {
            cmd.modify(PXCMD::HPCP::SET);
        }
        port.cmd.set(cmd.get());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn coalesced_ports_are_found_at_their_rpfn_function() {
        // X220: WLAN on port 1, ExpressCard on 3, the card reader on 4;
        // coalescing moved them to functions 0, 1 and 2.
        let mut rpfn = Rpfn(0);
        rpfn.set_function(RootPort::Rp0, 1);
        rpfn.set_function(RootPort::Rp1, 0);
        rpfn.set_function(RootPort::Rp2, 3);
        rpfn.set_function(RootPort::Rp3, 1);
        rpfn.set_function(RootPort::Rp4, 2);
        let enabled = [false, true, false, true, true, false, false, false];
        assert_eq!(
            rpfn.port_functions(&enabled),
            [None, Some(0), None, Some(1), Some(2), None, None, None]
        );
    }
}
