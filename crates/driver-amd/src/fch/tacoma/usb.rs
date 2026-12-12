// SPDX-License-Identifier: MIT OR Apache-2.0
//! The Tacoma FCH's USB: the xHCIs HC0 (2 USB3 + 5 USB2 ports, one combo
//! PHY) and HC1 (1 + 1), and the two USB4 routers with their xHCIs HC3
//! and HC4 (1 + 1 each) and C20 PHYs. The SMU owns their registers and
//! PHY firmware: the host sends their cold setup as a stream of BIOS-SMU
//! configuration updates ([`CONFIG_UPDATE`]) before PCIe training
//! ([`Usb::before_training`]), and starts them with [`USB_INIT`] after it
//! ([`Staged::after_training`]). The controllers are left for the OS's
//! xHCI and USB4 drivers; nothing here starts a connection manager.
//!
//! The stream is openSIL's Tacoma code (3mdeb `68ea1160`
//! `FchXhciInitTc.c`, `FchCioInitTc.c`, `FchXhci.c`, `FchCio.c`), checked
//! against what it sent on Framework 16 unit 516 under coreboot
//! (`evidence/fw16-unit516/coreboot-edk2.log`: 107 updates and 67h, each answered
//! 1, then `USB_INIT` `8303001Bh`) and against the Framework BIOS 4.05
//! FchTacomaPei (`typec-display/opus` §4: the same 0xE/0xD operations).
//!
//! An update's arguments are a register offset in the controller, a mask,
//! the value and a selector: operation\[31:24\], host\[23:20\] (0/1 the
//! xHCIs, 3/4 the USB4 xHCIs, 5/7 the routers, 6/8 their PHYs) and a
//! register group or operand\[3:0\]. Operation 1 writes a register
//! (`(old & !mask) | value` in the SMU), C0h loads PHY SRAM, D0h sets the
//! combo PHY's DDI mode or a router's TxFFE, E0h the PD interrupt mode,
//! F1h/F3h/F4h/F5h a router's CLx, P4 power gating, link speed and debug
//! streaming.
//!
//! Where it differs from openSIL, deliberately:
//! - openSIL ends the xHCI setup with BIOS-SMU message 0 (its
//!   `FchInitEnvUsb` passes no request ID; the SMU answers FEh, unknown):
//!   not sent.
//! - The AM5-only USB4 PHY overrides (`FchCioOemUsb4PhyConfigureTc`,
//!   gated by `ISSOCPHXAM5`; its third write selects HC0 because
//!   `8 << 1` overflows the host field) are not sent: the Framework 16 is
//!   FP7r2 and its BIOS has no such writes.
//! - Every SMU response is checked; openSIL logs and continues.
use crate::{
    nbio::iohc::{NB_PCI_CTRL, NbPciCtrl},
    smn::{SmnAccess, SmnReg},
    smu::{self, SmuMessages},
};
use tock_registers::{
    interfaces::{ReadWriteable, Readable},
    register_bitfields,
};

/// BIOS-SMU `UsbInit`: start the controllers [`Init`] names.
pub const USB_INIT: u32 = 0x2b;
/// BIOS-SMU `UsbConfigUpdate`.
pub const CONFIG_UPDATE: u32 = 0x2c;
/// BIOS-SMU `DisableUsbDbgClk`, argument 0 = 1 to gate the debug clock.
pub const DEBUG_CLOCK: u32 = 0x67;

register_bitfields![u32,
    /// SMN 0x03810A84 (openSIL `FchXhciCheckUsbControllerSkip`): a
    /// pre-silicon control the SMU firmware reads.
    pub Guard [
        SKIP_CONTROLLERS OFFSET(9) NUMBITS(1) [],
        SKIP_PHY OFFSET(10) NUMBITS(1) []
    ],
    /// An NBIF function's strap: EXIST.
    pub Strap [EXIST OFFSET(28) NUMBITS(1) []],
    /// IOHC bridge control of a USB4 router's PCIe tunnel bridge.
    pub BridgeControl [
        BRIDGE_DISABLE OFFSET(0) NUMBITS(1) [],
        CONFIG_DISABLE OFFSET(2) NUMBITS(1) []
    ]
];

pub const GUARD: SmnReg<Guard::Register> = SmnReg::new(0x0381_0a84);
/// The NBIF straps of HC0, HC1, HC3, HC4 and the routers 0 and 1.
pub const STRAP_HC0: SmnReg<Strap::Register> = SmnReg::new(0x1013_4600);
pub const STRAP_HC1: SmnReg<Strap::Register> = SmnReg::new(0x1013_4800);
pub const STRAP_HC3: SmnReg<Strap::Register> = SmnReg::new(0x1013_6600);
pub const STRAP_HC4: SmnReg<Strap::Register> = SmnReg::new(0x1013_6800);
pub const STRAP_ROUTER: [SmnReg<Strap::Register>; 2] =
    [SmnReg::new(0x1013_6a00), SmnReg::new(0x1013_6c00)];
/// The routers' PCIe tunnel bridges (IOHC PCIE2/PCIE3 bridge control).
pub const TUNNEL_BRIDGE: [SmnReg<BridgeControl::Register>; 2] =
    [SmnReg::new(0x13b3_5004), SmnReg::new(0x13b3_7004)];
/// The Phoenix IOHC's NB_PCI_CTRL (D0F0x4C at IOHC 0x13B10000).
const PCI_CTRL: SmnReg<NbPciCtrl::Register> = NB_PCI_CTRL.offset(0x1_0000);

/// A host in the selector.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u32)]
pub enum Host {
    Xhci0 = 0,
    Xhci1 = 1,
    Xhci3 = 3,
    Xhci4 = 4,
    Router0 = 5,
    Phy0 = 6,
    Router1 = 7,
    Phy1 = 8,
}
const ROUTERS: [Host; 2] = [Host::Router0, Host::Router1];
const PHYS: [Host; 2] = [Host::Phy0, Host::Phy1];

/// The selector of operation `operation` on `host` with operand `low`.
pub const fn selector(operation: u8, host: Host, low: u32) -> u32 {
    (operation as u32) << 24 | (host as u32) << 20 | low
}

/// The USB 2.0 PHY tuning of a port (openSIL `FCH_USB20_PHY`; the
/// Synopsys femtoPHY parameter names).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Usb2Phy {
    pub compdistune: u8,
    pub pllbtune: u8,
    pub pllitune: u8,
    pub pllptune: u8,
    pub sqrxtune: u8,
    pub txfslstune: u8,
    pub txpreempamptune: u8,
    pub txpreemppulsetune: u8,
    pub txrisetune: u8,
    pub txvreftune: u8,
    pub txhsxvtune: u8,
    pub txrestune: u8,
}
impl Usb2Phy {
    /// USB2 lane parameter control 0 (11C000h + 400h * port).
    const fn control0(&self) -> u32 {
        (self.compdistune as u32 & 0xf)
            | (self.pllbtune as u32 & 1) << 4
            | (self.pllitune as u32 & 3) << 6
            | (self.pllptune as u32 & 0xf) << 8
            | (self.sqrxtune as u32 & 0xf) << 12
            | (self.txfslstune as u32 & 0xf) << 16
            | (self.txpreempamptune as u32 & 7) << 20
            | (self.txpreemppulsetune as u32 & 1) << 23
            | (self.txrisetune as u32 & 3) << 24
            | (self.txvreftune as u32 & 0xf) << 28
    }
    /// USB2 lane parameter control 1 (11C004h + 400h * port).
    const fn control1(&self) -> u32 {
        (self.txhsxvtune as u32 & 3) | (self.txrestune as u32 & 3) << 2
    }
}

/// The USB 3 PHY tuning of a port (openSIL `FCH_USB3_PHY`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Usb3Phy {
    pub tx_term_ctrl: u8,
    pub rx_term_ctrl: u8,
    pub tx_vboost_lvl_en: bool,
    pub tx_vboost_lvl: u8,
}

/// A board's PHY tuning (openSIL `FCH_TC_USB_OEM_PLATFORM_TABLE`): USB2
/// ports HC0 0-4, HC1 0, HC3 0, HC4 0; USB3 ports HC0 0-1, HC1 0; the
/// static mode of the combo PHYs of HC0, HC3, HC4 (0 USB-C).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Phy {
    pub usb2: [Usb2Phy; 8],
    pub usb3: [Usb3Phy; 3],
    pub combo: [u8; 3],
}

/// A router's TxFFE (openSIL `TxFFEMode`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TxFfe {
    /// The PHY firmware's default.
    Default,
    /// The firmware's adaptation, no preset.
    Firmware,
    /// Preset lane 0 \[3:0\], lane 1 \[7:4\].
    Preset(u8),
}

/// One USB4 router and its xHCI (openSIL `FCH_USB4_HOST`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Usb4 {
    /// Set up at all (`InitEnable`): its PHY, xHCI and router.
    pub enable: bool,
    /// The router (`HostEnable`); without it its PCIe tunnel bridge is
    /// hidden.
    pub router: bool,
    /// Its xHCI (not `Usb3HCDisable`).
    pub xhci: bool,
    /// The PHY firmware (`PhyEnable`).
    pub phy: bool,
    /// Tunnels off: USB3, PCIe (which also hides the bridge), DP.
    pub no_usb3_tunnel: bool,
    pub no_pcie_tunnel: bool,
    pub no_dp_tunnel: bool,
    /// Adapters hidden: USB3, PCIe, DP (two bits).
    pub hide_usb3: bool,
    pub hide_pcie: bool,
    pub hide_dp: u8,
    /// Thunderbolt 3 compatibility.
    pub tbt3: bool,
    /// Gen 3 (40 Gb/s) capable, and linked at Gen 2/3 rather than Gen 2.
    pub gen3: bool,
    pub gen3_link: bool,
    pub tx_ffe: TxFfe,
    pub clx: bool,
    pub p4_power_gating: bool,
    /// The xHCI's SuperSpeed port off (and the router with it).
    pub no_superspeed: bool,
}
impl Usb4 {
    /// openSIL's default (`mFchUsbDefaults`), what unit 516 ran.
    pub const DEFAULT: Self = Self {
        enable: true,
        router: true,
        xhci: true,
        phy: true,
        no_usb3_tunnel: false,
        no_pcie_tunnel: false,
        no_dp_tunnel: false,
        hide_usb3: false,
        hide_pcie: false,
        hide_dp: 0,
        tbt3: true,
        gen3: true,
        gen3_link: true,
        tx_ffe: TxFfe::Default,
        clx: false,
        p4_power_gating: false,
        no_superspeed: false,
    };
    fn routed(&self) -> bool {
        self.enable && self.router
    }
}

/// A board's USB (openSIL `FCHUSB_INPUT_BLK`; Framework's FchTacomaPei
/// policy block, typec-display §4). Port bitmaps: USB2 HC0 ports 0-4 at
/// \[4:0\], HC1 at \[5\], HC3 at \[8\], HC4 at \[12\]; USB3 HC0 \[1:0\],
/// HC1 \[2\], HC3 \[4\], HC4 \[6\]. [`Policy::force_gen1`]: HC0 \[1:0\],
/// HC1 \[2\], HC3 \[3\], HC4 \[4\].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Policy {
    pub xhci: [bool; 2],
    pub usb4: [Usb4; 2],
    pub usb2_off: u16,
    pub usb3_off: u8,
    /// The over-current pin of each port, a nibble per port (Fh none):
    /// HC0 (7 ports), HC1, HC3, HC4 (2 each).
    pub over_current: [u32; 4],
    /// Over-current inputs active low.
    pub over_current_low: bool,
    /// HC0's removable ports: USB2 \[4:0\], USB3 \[17:16\]; HC1's USB2
    /// at \[5\], USB3 at \[18\].
    pub removable: u32,
    pub force_gen1: u8,
    /// Control transfer phases in separate (micro)frames.
    pub sparse: bool,
    /// HC0's combo PHY DDI mode (0: USB; the K11's board code sets it
    /// for an HDMI DDI 4).
    pub ddi_mode: u8,
    pub debug_clock_off: bool,
    /// Ports whose PD controller interrupts the SMU: bit 0 HC0, bit 2
    /// router 0's PHY, bit 3 router 1's.
    pub pd_interrupt: u8,
    pub phy: Option<Phy>,
    /// Debug streaming off on both routers.
    pub no_debug_streaming: bool,
}
impl Policy {
    /// openSIL's defaults: everything on, no tuning.
    pub const DEFAULT: Self = Self {
        xhci: [true, true],
        usb4: [Usb4::DEFAULT, Usb4::DEFAULT],
        usb2_off: 0,
        usb3_off: 0,
        over_current: [0x0fff_ffff, 0xff, 0xff, 0xff],
        over_current_low: false,
        removable: 0,
        force_gen1: 0,
        sparse: true,
        ddi_mode: 0,
        debug_clock_off: false,
        pd_interrupt: 0,
        phy: None,
        no_debug_streaming: false,
    };
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    /// A policy value doesn't fit its field.
    Policy,
    /// An SMN register read all ones.
    Unavailable,
    /// The SMU's guard says to leave the controllers alone.
    Skipped,
    /// Which update, counted from 0, and why.
    Smu(usize, smu::Error),
}

/// The USB setup of a board, checked: nothing sent yet.
pub struct Usb {
    policy: Policy,
}
/// The configuration updates are in; [`USB_INIT`] is next, after PCIe
/// training.
#[must_use]
pub struct Staged {
    init: [u32; 4],
    updates: usize,
}

impl Usb {
    pub fn new(policy: &Policy) -> Result<Self, Error> {
        let p = policy;
        let fits = p.usb2_off & !0x113f == 0
            && p.usb3_off & !0x57 == 0
            && p.over_current[0] & !0x0fff_ffff == 0
            && p.over_current[1..].iter().all(|&oc| oc & !0xff == 0)
            && p.removable & !0x0007_003f == 0
            && p.force_gen1 & !0x1f == 0
            && p.ddi_mode & !0xf == 0
            && p.pd_interrupt & !0x0d == 0
            && p.usb4.iter().all(|r| r.hide_dp & !3 == 0);
        if !fits {
            return Err(Error::Policy);
        }
        Ok(Self { policy: *policy })
    }

    /// Before PCIe training: hide the functions the board turns off,
    /// stage the xHCI and router setup in the SMU, take the IOHC's USB
    /// PME off. Cold boot only (openSIL has an S3 variant).
    pub fn before_training(
        self,
        smn: &impl SmnAccess,
        smu: &impl SmuMessages,
    ) -> Result<Staged, Error> {
        let p = &self.policy;
        let guard = read(smn, GUARD)?;
        for (on, strap) in [(p.xhci[0], STRAP_HC0), (p.xhci[1], STRAP_HC1)]
            .into_iter()
            .chain((0..2).map(|r| (p.usb4[r].routed(), STRAP_ROUTER[r])))
        {
            if !on {
                hide(smn, strap)?;
            }
        }
        let mut stream = Stream { smu, sent: 0 };
        let mut init = [1 << 31, 0, 0, 0];
        if p.xhci.iter().any(|&on| on) {
            if guard.is_set(Guard::SKIP_CONTROLLERS) {
                return Err(Error::Skipped);
            }
            xhci(p, &mut stream, guard.is_set(Guard::SKIP_PHY))?;
            for (c, &on) in p.xhci.iter().enumerate() {
                init[0] |= u32::from(on) << c;
            }
            if p.xhci[0] {
                init[1] |= u32::from(p.phy.map_or(0, |phy| phy.combo[0] & 0xf));
                init[3] |= u32::from(p.usb3_off & 3);
            }
            if p.xhci[1] {
                init[3] |= u32::from(p.usb3_off >> 2 & 1) << 4;
            }
        }
        let pme = smn.reg(PCI_CTRL);
        if pme.get() == u32::MAX {
            return Err(Error::Unavailable);
        }
        pme.modify(NbPciCtrl::USB_PME_DISABLE::SET);
        if p.usb4.iter().any(|r| r.enable) {
            if guard.is_set(Guard::SKIP_CONTROLLERS) {
                return Err(Error::Skipped);
            }
            usb4(p, smn, &mut stream, guard.is_set(Guard::SKIP_PHY))?;
            for (r, router) in p.usb4.iter().enumerate().filter(|(_, r)| r.enable) {
                init[0] |= u32::from(router.phy) << (24 + r);
                if router.router && !router.no_superspeed {
                    init[0] |= 1 << (16 + r);
                }
                if !router.router {
                    bridge_off(smn, r)?;
                }
                if router.xhci {
                    init[0] |= 1 << (3 + r);
                } else {
                    hide(smn, [STRAP_HC3, STRAP_HC4][r])?;
                }
                init[3] |= u32::from(router.no_superspeed) << (24 + r);
                init[2] |= u32::from(p.phy.map_or(0, |phy| phy.combo[1 + r] & 0xf)) << (8 * r);
            }
        }
        Ok(Staged {
            init,
            updates: stream.sent,
        })
    }
}

impl Staged {
    /// The updates sent.
    pub fn updates(&self) -> usize {
        self.updates
    }
    /// The `USB_INIT` arguments: the controllers, the combo PHY modes,
    /// the SuperSpeed ports off (openSIL `USB_INIT_DATA`, dwords 0-3).
    pub fn init(&self) -> [u32; 4] {
        self.init
    }
    /// After PCIe training (openSIL `FchUsbAfterPcieTrainingDoneTc`):
    /// the SMU brings up the PHYs and controllers. The xHCIs and NHIs
    /// enumerate afterwards.
    pub async fn after_training(self, smu: &impl SmuMessages) -> Result<(), Error> {
        let [a, b, c, d] = self.init;
        smu.send_async(USB_INIT, &mut [a, b, c, d, 0, 0])
            .await
            .map_err(|e| Error::Smu(self.updates, e))
    }
}

fn read<R: tock_registers::RegisterLongName>(
    smn: &impl SmnAccess,
    reg: SmnReg<R>,
) -> Result<tock_registers::LocalRegisterCopy<u32, R>, Error> {
    let value = smn.reg(reg).extract();
    if value.get() == u32::MAX {
        return Err(Error::Unavailable);
    }
    Ok(value)
}

/// Clear a function's EXIST strap.
fn hide(smn: &impl SmnAccess, strap: SmnReg<Strap::Register>) -> Result<(), Error> {
    read(smn, strap)?;
    smn.reg(strap).modify(Strap::EXIST::CLEAR);
    Ok(())
}

/// Hide router `r`'s PCIe tunnel bridge (openSIL `FchCioPcieDisableTc`).
fn bridge_off(smn: &impl SmnAccess, r: usize) -> Result<(), Error> {
    read(smn, TUNNEL_BRIDGE[r])?;
    smn.reg(TUNNEL_BRIDGE[r])
        .modify(BridgeControl::BRIDGE_DISABLE::SET + BridgeControl::CONFIG_DISABLE::SET);
    Ok(())
}

struct Stream<'a, M> {
    smu: &'a M,
    sent: usize,
}
impl<M: SmuMessages> Stream<'_, M> {
    fn send(&mut self, id: u32, args: [u32; 4]) -> Result<(), Error> {
        let [a, b, c, d] = args;
        self.smu
            .send(id, &mut [a, b, c, d, 0, 0])
            .map_err(|e| Error::Smu(self.sent, e))?;
        self.sent += 1;
        Ok(())
    }
    /// Operation 1: `(reg & !mask) | value` of `reg` in register group
    /// `group` of `host`.
    fn write(
        &mut self,
        host: Host,
        group: u32,
        reg: u32,
        mask: u32,
        value: u32,
    ) -> Result<(), Error> {
        self.send(CONFIG_UPDATE, [reg, mask, value, selector(1, host, group)])
    }
    /// An operation without a register.
    fn op(&mut self, operation: u8, host: Host, low: u32) -> Result<(), Error> {
        self.send(CONFIG_UPDATE, [0, 0, 0, selector(operation, host, low)])
    }
}

/// The USB container's registers (group 1, `USB31USBCONTAINERREGCNTR0`).
const REMOVABLE: u32 = 0x18_0114;
const RAS: u32 = 0x18_0118;
const OVER_CURRENT: u32 = 0x18_0120;
const PORT_DISABLE: u32 = 0x18_012c;
/// Over-current polarity \[8\], USB3 PHY port select \[15:12\], force
/// Gen 1 \[17:16\].
const PORT_CONTROL: u32 = 0x18_0130;
const USB2_CONTROL0: u32 = 0x11_c000;
const USB2_CONTROL1: u32 = 0x11_c004;
const USB3_TERMINATION: u32 = 0x16_8028;
/// Group 2: the USB3 PHY's vboost (`DWCUSB31SSPPHY` 0x88).
const USB3_VBOOST: u32 = 0x12_0088;
/// Group 3: the xHCI's 0xC12C, sparse mode \[17\].
const XHCI_C12C: u32 = 0xc12c;

/// HC0, HC1 and their PHYs (openSIL `FchXhciInitBootProgramTc`).
fn xhci(p: &Policy, s: &mut Stream<'_, impl SmuMessages>, skip_phy: bool) -> Result<(), Error> {
    let hosts = [Host::Xhci0, Host::Xhci1];
    // FchXhciCommonRegInitTc: what openSIL calls platform independent.
    // 0x124790/0x124B8C/0x124B90 write bit 0 under mask bit 20, as
    // openSIL and unit 516 sent them.
    for (&host, _) in hosts.iter().zip(p.xhci).filter(|(_, on)| *on) {
        let b = |n: u32| 1 << n;
        for (group, reg, mask, value) in [
            (1, RAS, b(8), b(8)),
            (1, 0x16_8000, b(0), b(0)),
            (1, 0x16_8400, b(0), b(0)),
            (1, 0x16_8040, b(20), b(20)),
            (1, 0x16_8440, b(20), b(20)),
            (2, PORT_CONTROL, 0xf000, 0),
            (2, 0x12_478c, b(0), b(0)),
            (2, 0x12_4790, b(20), b(0)),
            (2, 0x12_4b8c, b(20), b(0)),
            (2, 0x12_4b90, b(20), b(0)),
            (2, 0x12_4788, b(3), b(3)),
            (2, 0x12_4b88, b(3), b(3)),
            (3, 0xc1b0, b(29), b(29)),
            (3, XHCI_C12C, b(18), 0),
            (3, 0xc608, 0xfffc_0000, 0x3014_0000),
            (3, 0xc604, b(2), b(2)),
        ] {
            s.write(host, group, reg, mask, value)?;
        }
    }
    let (usb2, usb3) = (u32::from(p.usb2_off), u32::from(p.usb3_off));
    s.write(
        Host::Xhci0,
        1,
        PORT_DISABLE,
        0x3_001f,
        usb2 & 0x1f | (usb3 & 3) << 16,
    )?;
    s.write(
        Host::Xhci1,
        1,
        PORT_DISABLE,
        0x1_0001,
        usb2 >> 5 & 1 | (usb3 >> 2 & 1) << 16,
    )?;
    s.write(Host::Xhci0, 1, OVER_CURRENT, 0x0fff_ffff, p.over_current[0])?;
    s.write(Host::Xhci1, 1, OVER_CURRENT, 0xff, p.over_current[1])?;
    let polarity = u32::from(p.over_current_low) << 8;
    for host in [Host::Xhci0, Host::Xhci1, Host::Xhci3, Host::Xhci4] {
        s.write(host, 1, PORT_CONTROL, 1 << 8, polarity)?;
    }
    // openSIL masks with the value itself: only set bits are written.
    let hc0 = p.removable & 0x3_001f;
    s.write(Host::Xhci0, 1, REMOVABLE, hc0, hc0)?;
    let hc1 = p.removable >> 5 & 1 | (p.removable >> 18 & 1) << 16;
    s.write(Host::Xhci1, 1, REMOVABLE, hc1, hc1)?;
    let gen1 = u32::from(p.force_gen1);
    s.write(Host::Xhci0, 1, PORT_CONTROL, 3 << 16, (gen1 & 3) << 16)?;
    s.write(Host::Xhci1, 1, PORT_CONTROL, 1 << 16, (gen1 >> 2 & 1) << 16)?;
    let sparse = u32::from(p.sparse) << 17;
    for host in [Host::Xhci0, Host::Xhci1, Host::Xhci3, Host::Xhci4] {
        s.write(host, 3, XHCI_C12C, 1 << 17, sparse)?;
    }
    if let Some(phy) = &p.phy {
        let ports = (0..5)
            .map(|n: u32| (Host::Xhci0, n, n as usize))
            .chain([(Host::Xhci1, 0, 5)]);
        for (host, port, n) in ports {
            usb2_phy(s, host, port, &phy.usb2[n])?;
        }
        let term = |t: &Usb3Phy| u32::from(t.tx_term_ctrl & 7) | u32::from(t.rx_term_ctrl & 7) << 8;
        s.write(Host::Xhci0, 1, USB3_TERMINATION, 0x707, term(&phy.usb3[0]))?;
        s.write(
            Host::Xhci0,
            1,
            USB3_TERMINATION + 0x400,
            0x707,
            term(&phy.usb3[1]),
        )?;
        usb3_vboost(s, Host::Xhci0, 0, &phy.usb3[0])?;
        if p.usb3_off & 2 == 0 {
            usb3_vboost(s, Host::Xhci0, 1, &phy.usb3[1])?;
        }
        s.write(Host::Xhci1, 1, USB3_TERMINATION, 0x707, term(&phy.usb3[2]))?;
        usb3_vboost(s, Host::Xhci1, 0, &phy.usb3[2])?;
    }
    if !skip_phy {
        // PHY SRAM: HC0's combo PHY (1) and standalone PHY (2), HC1's.
        if p.xhci[0] {
            s.op(0xc0, Host::Xhci0, 1)?;
            s.op(0xc0, Host::Xhci0, 2)?;
        }
        if p.xhci[1] {
            s.op(0xc0, Host::Xhci1, 2)?;
        }
    }
    if p.xhci[0] {
        s.op(0xd0, Host::Xhci0, p.ddi_mode.into())?;
    }
    s.send(DEBUG_CLOCK, [p.debug_clock_off.into(), 0, 0, 0])?;
    if p.xhci[0] && p.pd_interrupt & 1 != 0 {
        s.op(0xe0, Host::Xhci0, 1)?;
    }
    Ok(())
}

fn usb2_phy(
    s: &mut Stream<'_, impl SmuMessages>,
    host: Host,
    port: u32,
    t: &Usb2Phy,
) -> Result<(), Error> {
    s.write(
        host,
        1,
        USB2_CONTROL0 + 0x400 * port,
        0xf3ff_ffdf,
        t.control0(),
    )?;
    s.write(host, 1, USB2_CONTROL1 + 0x400 * port, 0xf, t.control1())
}

/// Select USB3 port `port`'s PHY, then its vboost.
fn usb3_vboost(
    s: &mut Stream<'_, impl SmuMessages>,
    host: Host,
    port: u32,
    t: &Usb3Phy,
) -> Result<(), Error> {
    s.write(host, 1, PORT_CONTROL, 0xf000, port << 12)?;
    let vboost = u32::from(t.tx_vboost_lvl_en) << 7 | u32::from(t.tx_vboost_lvl & 7) << 4;
    s.write(host, 2, USB3_VBOOST, 0xf0, vboost)
}

/// The routers' registers (group 6): tunnels off, adapters hidden,
/// TBT3 off; group 3: Gen 3.
const TBT3: u32 = 0xe_7b04;
const ADAPTER_HIDE: u32 = 0xe_7b08;
const TUNNEL_OFF: u32 = 0xe_7b0c;
const GEN3_D8264: u32 = 0xd_8264;
const GEN3_D8270: u32 = 0xd_8270;

/// HC3, HC4, the routers and their PHYs (openSIL `FchCioInitBootProgramTc`).
fn usb4(
    p: &Policy,
    smn: &impl SmnAccess,
    s: &mut Stream<'_, impl SmuMessages>,
    skip_phy: bool,
) -> Result<(), Error> {
    let (usb2, usb3) = (u32::from(p.usb2_off), u32::from(p.usb3_off));
    for (r, host) in [Host::Xhci3, Host::Xhci4].into_iter().enumerate() {
        let off = usb2 >> (8 + 4 * r) & 1 | (usb3 >> (4 + 2 * r) & 1) << 16;
        s.write(host, 1, PORT_DISABLE, 0x1_0001, off)?;
    }
    s.write(Host::Xhci3, 1, OVER_CURRENT, 0xff, p.over_current[2])?;
    s.write(Host::Xhci4, 1, OVER_CURRENT, 0xff, p.over_current[3])?;
    let gen1 = u32::from(p.force_gen1);
    s.write(Host::Xhci3, 1, PORT_CONTROL, 1 << 16, (gen1 >> 3 & 1) << 16)?;
    s.write(Host::Xhci4, 1, PORT_CONTROL, 1 << 16, (gen1 >> 4 & 1) << 16)?;
    for (r, router) in p.usb4.iter().enumerate().filter(|(_, r)| r.routed()) {
        if router.no_pcie_tunnel {
            bridge_off(smn, r)?;
        }
        let off = u32::from(router.no_usb3_tunnel)
            | u32::from(router.no_pcie_tunnel) << 8
            | u32::from(router.no_dp_tunnel) << 16;
        s.write(ROUTERS[r], 6, TUNNEL_OFF, 0x1_0101, off)?;
    }
    for (r, router) in p.usb4.iter().enumerate().filter(|(_, r)| r.routed()) {
        if router.hide_pcie {
            bridge_off(smn, r)?;
        }
        let hidden = u32::from(router.hide_usb3)
            | u32::from(router.hide_pcie) << 8
            | u32::from(router.hide_dp) << 16;
        s.write(ROUTERS[r], 6, ADAPTER_HIDE, 0x3_0101, hidden)?;
    }
    for (r, _) in p
        .usb4
        .iter()
        .enumerate()
        .filter(|(_, r)| r.routed() && !r.tbt3)
    {
        s.write(ROUTERS[r], 6, TBT3, 1, 1)?;
    }
    // TxFFE and Gen 3 go to both routers, enabled or not, as in openSIL.
    for (r, router) in p.usb4.iter().enumerate() {
        let (preset, mode) = match router.tx_ffe {
            TxFfe::Default => (0, 0),
            TxFfe::Firmware => (0, 1),
            TxFfe::Preset(value) => (value.into(), 2),
        };
        s.send(
            CONFIG_UPDATE,
            [preset, mode, 0, selector(0xd0, ROUTERS[r], 0)],
        )?;
    }
    for (r, router) in p.usb4.iter().enumerate() {
        let gen3 = u32::from(router.gen3);
        s.write(ROUTERS[r], 3, GEN3_D8264, 1 << 13, gen3 << 13)?;
        s.write(ROUTERS[r], 3, GEN3_D8270, 1 << 18, gen3 << 18)?;
    }
    if let Some(phy) = &p.phy {
        usb2_phy(s, Host::Xhci3, 0, &phy.usb2[6])?;
        usb2_phy(s, Host::Xhci4, 0, &phy.usb2[7])?;
    }
    if !skip_phy {
        for (r, _) in p.usb4.iter().enumerate().filter(|(_, r)| r.enable) {
            s.op(0xc0, PHYS[r], 3)?;
        }
    }
    for (r, router) in p.usb4.iter().enumerate() {
        if router.enable && p.pd_interrupt & (4 << r) != 0 {
            s.op(0xe0, PHYS[r], 1)?;
        }
    }
    for (operation, on) in [
        (0xf1, (|r: &Usb4| r.clx) as fn(&Usb4) -> bool),
        (0xf3, |r: &Usb4| r.p4_power_gating),
        (0xf4, |r: &Usb4| r.gen3_link),
    ] {
        for (r, router) in p.usb4.iter().enumerate() {
            if router.enable && on(router) {
                s.op(operation, ROUTERS[r], 1)?;
            }
        }
    }
    // Debug streaming, both routers in lockstep: 0 on, 1 off.
    s.op(0xf5, Host::Router0, p.no_debug_streaming.into())
}

#[cfg(test)]
mod tests;
