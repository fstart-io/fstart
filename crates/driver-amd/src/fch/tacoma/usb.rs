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
//! The SMU answers each update of the stream as done, and the vendor
//! firmware of a board with this FCH runs the same operations.
//!
//! An update is [`crate::fch::usb`]'s, as on Songshan: it writes a field
//! of a register of a host ([`Host`]) or runs an operation on it
//! ([`Operation`]). The hosts are the four xHCIs, the routers and the
//! USB4 ports' PHYs; those beside HC0 and HC1, and the operations beside
//! the PHY firmware load, are this FCH's and named here.
//!
//! What a board chooses is which controllers and ports it has, the tuning
//! of their PHYs, each port's over-current input and their polarity, where
//! a PD controller interrupts and a router's P4 power gating ([`Policy`]).
//! The rest is the same on every board and written as such: no port has
//! a DeviceRemovable bit or a speed limit, every xHCI spreads a control
//! transfer over (micro)frames, and a router has every tunnel and adapter,
//! Thunderbolt 3 compatibility, the PHY firmware's TxFFE and Gen 3 links.
//!
//! What is deliberately not done:
//! - BIOS-SMU message 0 after the xHCI setup, which the SMU answers as
//!   unknown.
//! - The USB4 PHY overrides of the AM5 package: no board here has that
//!   package.
//! - The combo PHYs default to USB-C mode and HC0's DDI mode to 0 (USB);
//!   boards can override each controller's static combo PHY mode via
//!   [`ComboPhyMode`].
//!
//! Every SMU response is checked.
use crate::{
    fch::usb::{
        self as update, GUARD, Guard, Host, OVER_CURRENT, Operation, OverCurrent, PORT_CONTROL,
        PortControl, RAS_CONTROL, REMOVABLE, RasControl, SPARSE, Sparse, USB2_CONTROL1, USB3_TUNE,
        Usb2Control1, Usb3Tune, UsbReg, force_gen1, over_current,
    },
    nbio::iohc::{NB_PCI_CTRL, NbPciCtrl},
    smn::{SmnAccess, SmnReg},
    smu::{self, ARGUMENT_COUNT, SmuMessages},
};
use tock_registers::{
    RegisterLongName,
    fields::{Field, FieldValue},
    interfaces::{ReadWriteable, Readable},
    register_bitfields,
};

/// BIOS-SMU `UsbInit`: start the controllers its arguments name
/// ([`Staged::init`]).
const USB_INIT: u32 = 0x2b;
/// BIOS-SMU `UsbConfigUpdate`.
const CONFIG_UPDATE: u32 = 0x2c;

register_bitfields![u32,
    /// Space 1, 18012Ch, 32 bits: the ports that are off, a bit per port.
    /// The USB 2.0 ports start at bit 0 ([`usb2_off`]) and the SuperSpeed
    /// ports at bit 16 ([`usb3_off`]).
    PortDisable [
        /// HC0's five USB 2.0 ports.
        USB2 OFFSET(0) NUMBITS(5) [],
        /// Its two SuperSpeed ports.
        USB3 OFFSET(16) NUMBITS(2) []
    ],
    /// Space 1, 11C000h + 400h * port, 32 bits: a USB 2.0 port's lane
    /// parameter control 0.
    Usb2Control0 [
        COMPDISTUNE OFFSET(0) NUMBITS(4) [],
        PLLBTUNE OFFSET(4) NUMBITS(1) [],
        PLLITUNE OFFSET(6) NUMBITS(2) [],
        PLLPTUNE OFFSET(8) NUMBITS(4) [],
        SQRXTUNE OFFSET(12) NUMBITS(4) [],
        TXFSLSTUNE OFFSET(16) NUMBITS(4) [],
        TXPREEMPAMPTUNE OFFSET(20) NUMBITS(3) [],
        TXPREEMPPULSETUNE OFFSET(23) NUMBITS(1) [],
        TXRISETUNE OFFSET(24) NUMBITS(2) [],
        TXVREFTUNE OFFSET(28) NUMBITS(4) []
    ],
    /// Space 1, 168000h + 400h * port, 32 bits: a register of a
    /// SuperSpeed port's lane. Not publicly named.
    Lane168000 [
        BIT0 OFFSET(0) NUMBITS(1) []
    ],
    /// Space 1, 168028h + 400h * port, 32 bits: a SuperSpeed port's
    /// termination.
    Usb3Termination [
        TX_TERM_CTRL OFFSET(0) NUMBITS(3) [],
        RX_TERM_CTRL OFFSET(8) NUMBITS(3) []
    ],
    /// Space 1, 168040h + 400h * port, 32 bits. Not publicly named.
    Lane168040 [
        BIT20 OFFSET(20) NUMBITS(1) []
    ],
    /// Space 2, 124788h + 400h * port, 32 bits: a register of a
    /// SuperSpeed port's PHY, as the two after it. Not publicly named.
    Phy124788 [
        BIT3 OFFSET(3) NUMBITS(1) []
    ],
    /// Space 2, 12478Ch + 400h * port, 32 bits.
    Phy12478c [
        BIT0 OFFSET(0) NUMBITS(1) []
    ],
    /// Space 2, 124790h + 400h * port, 32 bits.
    Phy124790 [
        BIT0 OFFSET(0) NUMBITS(1) []
    ],
    /// Space 3, C1B0h, 32 bits: a register of the xHCI itself, as the
    /// two after it. Not publicly named.
    XhciC1b0 [
        BIT29 OFFSET(29) NUMBITS(1) []
    ],
    /// Space 3, C604h, 32 bits.
    XhciC604 [
        BIT2 OFFSET(2) NUMBITS(1) []
    ],
    /// Space 3, C608h, 32 bits.
    XhciC608 [
        BITS31_18 OFFSET(18) NUMBITS(14) []
    ],
    /// Space 6, E7B08h, 32 bits: a router's adapters that are hidden.
    AdapterHide [
        USB3 OFFSET(0) NUMBITS(1) [],
        PCIE OFFSET(8) NUMBITS(1) [],
        /// The two DisplayPort adapters.
        DP0 OFFSET(16) NUMBITS(1) [],
        DP1 OFFSET(17) NUMBITS(1) []
    ],
    /// Space 6, E7B0Ch, 32 bits: a router's tunnels that are off.
    TunnelOff [
        USB3 OFFSET(0) NUMBITS(1) [],
        PCIE OFFSET(8) NUMBITS(1) [],
        DP OFFSET(16) NUMBITS(1) []
    ],
    /// Space 3, D8264h, 32 bits: a register of a router, which with
    /// [`RouterD8270`] makes it Gen 3 (40 Gb/s) capable.
    RouterD8264 [
        GEN3 OFFSET(13) NUMBITS(1) []
    ],
    /// Space 3, D8270h, 32 bits.
    RouterD8270 [
        GEN3 OFFSET(18) NUMBITS(1) []
    ],
    /// Argument 0 of [`USB_INIT`], 32 bits: what the SMU starts.
    InitHosts [
        XHCI0 OFFSET(0) NUMBITS(1) [],
        XHCI1 OFFSET(1) NUMBITS(1) [],
        XHCI3 OFFSET(3) NUMBITS(1) [],
        XHCI4 OFFSET(4) NUMBITS(1) [],
        ROUTER0 OFFSET(16) NUMBITS(1) [],
        ROUTER1 OFFSET(17) NUMBITS(1) [],
        PHY0 OFFSET(24) NUMBITS(1) [],
        PHY1 OFFSET(25) NUMBITS(1) [],
        /// Always set.
        BIT31 OFFSET(31) NUMBITS(1) []
    ],
    /// Argument 3 of [`USB_INIT`], 32 bits: the SuperSpeed ports that are
    /// off.
    InitPortsOff [
        /// HC0's two ports.
        XHCI0_PORT0 OFFSET(0) NUMBITS(1) [],
        XHCI0_PORT1 OFFSET(1) NUMBITS(1) [],
        XHCI1 OFFSET(4) NUMBITS(1) [],
        XHCI3 OFFSET(24) NUMBITS(1) [],
        XHCI4 OFFSET(25) NUMBITS(1) []
    ]
];

use crate::nbio::iohc::IohcBridgeCntl as BridgeControl;
use crate::nbio::nbif::FUNC_STRAP0 as Strap;

/// The NBIF straps of HC0, HC1, HC3, HC4 and the routers 0 and 1.
pub(super) const STRAP_HC0: SmnReg<Strap::Register> = SmnReg::new(0x1013_4600);
pub(super) const STRAP_HC1: SmnReg<Strap::Register> = SmnReg::new(0x1013_4800);
pub(super) const STRAP_HC3: SmnReg<Strap::Register> = SmnReg::new(0x1013_6600);
pub(super) const STRAP_HC4: SmnReg<Strap::Register> = SmnReg::new(0x1013_6800);
const STRAP_ROUTER: [SmnReg<Strap::Register>; 2] =
    [SmnReg::new(0x1013_6a00), SmnReg::new(0x1013_6c00)];
/// The routers' PCIe tunnel bridges (IOHC PCIE2/PCIE3 bridge control).
const TUNNEL_BRIDGE: [SmnReg<BridgeControl::Register>; 2] =
    [SmnReg::new(0x13b3_5004), SmnReg::new(0x13b3_7004)];
/// The Phoenix IOHC's NB_PCI_CTRL (D0F0x4C at IOHC 0x13B10000).
const PCI_CTRL: SmnReg<NbPciCtrl::Register> = NB_PCI_CTRL.offset(0x1_0000);

const PORT_DISABLE: UsbReg<PortDisable::Register> = UsbReg::new(1, 0x18_012c);
/// Per USB 2.0 port, 400h apart.
const USB2_CONTROL0: UsbReg<Usb2Control0::Register> = UsbReg::new(1, 0x11_c000);
/// Per SuperSpeed port, 400h apart, as the five after it.
const LANE_168000: UsbReg<Lane168000::Register> = UsbReg::new(1, 0x16_8000);
const USB3_TERMINATION: UsbReg<Usb3Termination::Register> = UsbReg::new(1, 0x16_8028);
const LANE_168040: UsbReg<Lane168040::Register> = UsbReg::new(1, 0x16_8040);
const PHY_124788: UsbReg<Phy124788::Register> = UsbReg::new(2, 0x12_4788);
const PHY_12478C: UsbReg<Phy12478c::Register> = UsbReg::new(2, 0x12_478c);
const PHY_124790: UsbReg<Phy124790::Register> = UsbReg::new(2, 0x12_4790);
/// The port control register as the common setup reaches it, through the
/// USB3 PHY's space.
const PHY_PORT_CONTROL: UsbReg<PortControl::Register> = UsbReg::new(2, 0x18_0130);
const XHCI_C1B0: UsbReg<XhciC1b0::Register> = UsbReg::new(3, 0xc1b0);
const XHCI_C604: UsbReg<XhciC604::Register> = UsbReg::new(3, 0xc604);
const XHCI_C608: UsbReg<XhciC608::Register> = UsbReg::new(3, 0xc608);
const ADAPTER_HIDE: UsbReg<AdapterHide::Register> = UsbReg::new(6, 0xe_7b08);
const TUNNEL_OFF: UsbReg<TunnelOff::Register> = UsbReg::new(6, 0xe_7b0c);
const ROUTER_D8264: UsbReg<RouterD8264::Register> = UsbReg::new(3, 0xd_8264);
const ROUTER_D8270: UsbReg<RouterD8270::Register> = UsbReg::new(3, 0xd_8270);

/// USB 2.0 port `port`'s bit of [`PortDisable`].
const fn usb2_off(port: usize) -> Field<u32, PortDisable::Register> {
    Field::new(1, port)
}
/// SuperSpeed port `port`'s bit of [`PortDisable`].
const fn usb3_off(port: usize) -> Field<u32, PortDisable::Register> {
    Field::new(1, 16 + port)
}

/// The hosts beside HC0 and HC1, each by USB4 port: the port's xHCI
/// (HC3, HC4), its router and its PHY.
const USB4_XHCIS: [Host; 2] = [Host::new(3), Host::new(4)];
const ROUTERS: [Host; 2] = [Host::new(5), Host::new(7)];
const PHYS: [Host; 2] = [Host::new(6), Host::new(8)];

/// The DDI mode of HC0's combo PHY, the operand; a router's TxFFE, the
/// preset in argument 0 and how it is chosen in argument 1.
const MODE: Operation = Operation::new(0xd0);
/// The PD controller of the host's port interrupts the SMU.
const PD_INTERRUPT: Operation = Operation::new(0xe0);
/// The operand turns a router's P4 power gating on.
const P4_POWER_GATING: Operation = Operation::new(0xf3);
/// The operand lets a router link at Gen 3.
const GEN3_LINK: Operation = Operation::new(0xf4);
/// The operand turns debug streaming off, on both routers.
const DEBUG_STREAMING: Operation = Operation::new(0xf5);

/// The tuning of a USB 2.0 port's PHY, by the PHY's parameter names.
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
    /// Each field with the parameter that goes into it.
    fn control0(&self) -> [(Field<u32, Usb2Control0::Register>, u8); 10] {
        [
            (Usb2Control0::COMPDISTUNE, self.compdistune),
            (Usb2Control0::PLLBTUNE, self.pllbtune),
            (Usb2Control0::PLLITUNE, self.pllitune),
            (Usb2Control0::PLLPTUNE, self.pllptune),
            (Usb2Control0::SQRXTUNE, self.sqrxtune),
            (Usb2Control0::TXFSLSTUNE, self.txfslstune),
            (Usb2Control0::TXPREEMPAMPTUNE, self.txpreempamptune),
            (Usb2Control0::TXPREEMPPULSETUNE, self.txpreemppulsetune),
            (Usb2Control0::TXRISETUNE, self.txrisetune),
            (Usb2Control0::TXVREFTUNE, self.txvreftune),
        ]
    }
    fn control1(&self) -> [(Field<u32, Usb2Control1::Register>, u8); 2] {
        [
            (Usb2Control1::TXHSXVTUNE, self.txhsxvtune),
            (Usb2Control1::TXRESTUNE, self.txrestune),
        ]
    }
    fn fits(&self) -> bool {
        fit(&self.control0()) && fit(&self.control1())
    }
}

/// The tuning of a SuperSpeed port's PHY.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Usb3Phy {
    pub tx_term_ctrl: u8,
    pub rx_term_ctrl: u8,
    pub tx_vboost_lvl_en: bool,
    pub tx_vboost_lvl: u8,
}
impl Usb3Phy {
    fn termination(&self) -> [(Field<u32, Usb3Termination::Register>, u8); 2] {
        [
            (Usb3Termination::TX_TERM_CTRL, self.tx_term_ctrl),
            (Usb3Termination::RX_TERM_CTRL, self.rx_term_ctrl),
        ]
    }
    fn vboost(&self) -> [(Field<u32, Usb3Tune::Register>, u8); 2] {
        [
            (Usb3Tune::TX_VBOOST_LVL_EN, self.tx_vboost_lvl_en.into()),
            (Usb3Tune::TX_VBOOST_LVL, self.tx_vboost_lvl),
        ]
    }
    fn fits(&self) -> bool {
        fit(&self.termination()) && fit(&self.vboost())
    }
}

/// Whether every value fits its field.
fn fit<R: RegisterLongName>(fields: &[(Field<u32, R>, u8)]) -> bool {
    fields
        .iter()
        .all(|(field, value)| u32::from(*value) <= field.mask)
}
/// The fields with their values, as one update.
fn values<R: RegisterLongName>(fields: &[(Field<u32, R>, u8)]) -> FieldValue<u32, R> {
    all(fields
        .iter()
        .map(|(field, value)| field.val((*value).into())))
}

/// Static wiring mode of a Tacoma combo PHY (`USB_INIT` `arg1`/`arg2` bytes,
/// matching `openSIL-68ea1160` `FchUsb-api.h`/`FchUsbOemTc.h` and coreboot
/// `chip_opensil.h`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum ComboPhyMode {
    UsbC = 0,
    UsbOnly = 1,
    DpOnly = 2,
    UsbDp = 3,
}

/// USB-capable static combo PHY modes (excludes [`ComboPhyMode::DpOnly`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum UsbComboMode {
    UsbC = ComboPhyMode::UsbC as u8,
    UsbOnly = ComboPhyMode::UsbOnly as u8,
    UsbDp = ComboPhyMode::UsbDp as u8,
}

impl UsbComboMode {
    /// The encoded `USB_INIT` combo PHY byte for this mode.
    pub const fn combo_phy(self) -> ComboPhyMode {
        match self {
            Self::UsbC => ComboPhyMode::UsbC,
            Self::UsbOnly => ComboPhyMode::UsbOnly,
            Self::UsbDp => ComboPhyMode::UsbDp,
        }
    }
}

/// Static wiring mode of HC0's combo PHY (`USB_INIT` `arg1[7:0]`) and its
/// SuperSpeed port (SS1, hardware port 0). Separating `DpOnly` from `Usb`
/// makes enabling SS port 0 in DP-only wiring unrepresentable.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Xhci0ComboMode {
    /// DisplayPort-only wiring: SuperSpeed port 0 is disabled.
    DpOnly,
    /// USB-capable wiring with an optional SuperSpeed port 0.
    Usb {
        mode: UsbComboMode,
        port: Option<Usb3Port>,
    },
}

impl Xhci0ComboMode {
    /// The encoded `USB_INIT` combo PHY byte for this mode.
    pub const fn combo_phy(self) -> ComboPhyMode {
        match self {
            Self::DpOnly => ComboPhyMode::DpOnly,
            Self::Usb { mode, .. } => mode.combo_phy(),
        }
    }

    /// SuperSpeed port 0, if enabled.
    pub const fn port(self) -> Option<Usb3Port> {
        match self {
            Self::DpOnly => None,
            Self::Usb { port, .. } => port,
        }
    }
}

/// Static wiring mode of a USB4 port's combo PHY (`USB_INIT` `arg2` byte).
/// Separating `DpOnly` from `Usb` makes enabling a USB4 router or SuperSpeed
/// over-current pin in DP-only wiring unrepresentable.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Usb4Mode {
    /// DisplayPort-only wiring: SuperSpeed port and USB4 router are disabled.
    DpOnly,
    /// USB-capable wiring with optional SuperSpeed OC pin and USB4 router.
    Usb {
        mode: UsbComboMode,
        /// Over-current input pin for the controller's SuperSpeed port; `None`
        /// leaves it unconnected.
        usb3_oc: Option<OcPin>,
        /// Its router; `None` hides the router's function and its PCIe
        /// tunnel bridge, which leaves a USB 3 port.
        router: Option<Router>,
    },
}

impl Usb4Mode {
    /// The encoded `USB_INIT` combo PHY byte for this mode.
    pub const fn combo_phy(self) -> ComboPhyMode {
        match self {
            Self::DpOnly => ComboPhyMode::DpOnly,
            Self::Usb { mode, .. } => mode.combo_phy(),
        }
    }

    /// Whether the controller's SuperSpeed port is enabled.
    pub const fn has_usb3(self) -> bool {
        !matches!(self, Self::DpOnly)
    }

    /// The SuperSpeed port's over-current input pin, if present.
    pub const fn usb3_oc(self) -> Option<OcPin> {
        match self {
            Self::DpOnly => None,
            Self::Usb { usb3_oc, .. } => usb3_oc,
        }
    }

    /// The USB4 router, if enabled.
    pub const fn router(self) -> Option<Router> {
        match self {
            Self::DpOnly => None,
            Self::Usb { router, .. } => router,
        }
    }
}

/// An over-current input pin of a Tacoma xHCI controller (`OVER_CURRENT`
/// nibble value).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum OcPin {
    Oc0 = 0,
    Oc1 = 1,
    Oc2 = 2,
    Oc3 = 3,
}

/// A USB 2.0 port of HC0 or HC1.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Usb2Port {
    /// The tuning of its PHY; `None` leaves the PHY as it is.
    pub tuning: Option<Usb2Phy>,
    /// Over-current input pin for this port; `None` leaves it unconnected.
    pub oc: Option<OcPin>,
}
impl Usb2Port {
    /// No tuning and no over-current input.
    pub const DEFAULT: Self = Self {
        tuning: None,
        oc: None,
    };
}

/// A SuperSpeed port of HC0 or HC1.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Usb3Port {
    /// The tuning of its PHY; `None` leaves the PHY as it is.
    pub tuning: Option<Usb3Phy>,
    /// Over-current input pin for this port; `None` leaves it unconnected.
    pub oc: Option<OcPin>,
}
impl Usb3Port {
    /// No tuning and no over-current input.
    pub const DEFAULT: Self = Self {
        tuning: None,
        oc: None,
    };
}

/// HC0: five USB 2.0 ports and two SuperSpeed ports, port 0 on the combo
/// PHY it shares with a display output and port 1 standalone. A port that is
/// `None` is off.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Xhci0 {
    pub usb2: [Option<Usb2Port>; 5],
    /// Static wiring mode of HC0's combo PHY (`USB_INIT` `arg1[7:0]`) and
    /// its SuperSpeed port (SS1, port 0).
    pub combo_phy: Xhci0ComboMode,
    /// Standalone SuperSpeed port (SS2, port 1).
    pub usb3: Option<Usb3Port>,
    /// The PD controller of its USB-C port interrupts the SMU.
    pub pd_interrupt: bool,
}
impl Xhci0 {
    /// Every port on, as [`Usb2Port::DEFAULT`] and [`Usb3Port::DEFAULT`].
    pub const DEFAULT: Self = Self {
        usb2: [Some(Usb2Port::DEFAULT); 5],
        combo_phy: Xhci0ComboMode::Usb {
            mode: UsbComboMode::UsbC,
            port: Some(Usb3Port::DEFAULT),
        },
        usb3: Some(Usb3Port::DEFAULT),
        pd_interrupt: false,
    };

    /// Both SuperSpeed ports in hardware index order (port 0 on the combo
    /// PHY, port 1 standalone).
    pub const fn usb3_ports(&self) -> [Option<Usb3Port>; 2] {
        [self.combo_phy.port(), self.usb3]
    }
}

/// HC1: one USB 2.0 port and one SuperSpeed port. A port that is `None`
/// is off.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Xhci1 {
    pub usb2: Option<Usb2Port>,
    pub usb3: Option<Usb3Port>,
}
impl Xhci1 {
    pub const DEFAULT: Self = Self {
        usb2: Some(Usb2Port::DEFAULT),
        usb3: Some(Usb3Port::DEFAULT),
    };
}

/// The router of a USB4 port.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Router {
    pub p4_power_gating: bool,
}
impl Router {
    pub const DEFAULT: Self = Self {
        p4_power_gating: false,
    };
}

/// A USB4 port that a board has: its PHY and its xHCI (HC3, HC4), which
/// has one USB 2.0 port and, unless wired `DpOnly`, one SuperSpeed port for
/// what is not tunnelled and an optional USB4 router.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Usb4 {
    /// The tuning of the PHY of the xHCI's USB 2.0 port; `None` leaves
    /// the PHY as it is.
    pub usb2_tuning: Option<Usb2Phy>,
    /// The PD controller of the port interrupts the SMU.
    pub pd_interrupt: bool,
    /// Over-current input pin for the controller's USB 2.0 port; `None`
    /// leaves it unconnected.
    pub usb2_oc: Option<OcPin>,
    /// Static wiring mode of the port's combo PHY, SuperSpeed OC pin and router.
    pub mode: Usb4Mode,
}
impl Usb4 {
    /// With the router, no tuning and no over-current inputs.
    pub const DEFAULT: Self = Self {
        usb2_tuning: None,
        pd_interrupt: false,
        usb2_oc: None,
        mode: Usb4Mode::Usb {
            mode: UsbComboMode::UsbC,
            usb3_oc: None,
            router: Some(Router::DEFAULT),
        },
    };

    /// The port's USB4 router, if enabled.
    pub const fn router(&self) -> Option<Router> {
        self.mode.router()
    }
}

/// A board's USB: what is wired to each port of each controller. A
/// controller or USB4 port that is `None` is not set up and its
/// functions are hidden.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Policy {
    pub xhci0: Option<Xhci0>,
    pub xhci1: Option<Xhci1>,
    pub usb4: [Option<Usb4>; 2],
    /// Over-current inputs active low.
    pub over_current_low: bool,
}
impl Policy {
    /// Everything on, no tuning.
    pub const DEFAULT: Self = Self {
        xhci0: Some(Xhci0::DEFAULT),
        xhci1: Some(Xhci1::DEFAULT),
        usb4: [Some(Usb4::DEFAULT); 2],
        over_current_low: false,
    };

    /// The xHCIs that are on, HC0 first.
    fn xhcis(&self) -> impl Iterator<Item = Host> {
        [
            (Host::XHCI0, self.xhci0.is_some()),
            (Host::XHCI1, self.xhci1.is_some()),
            (USB4_XHCIS[0], self.usb4[0].is_some()),
            (USB4_XHCIS[1], self.usb4[1].is_some()),
        ]
        .into_iter()
        .filter_map(|(host, on)| on.then_some(host))
    }

    /// The USB4 ports that are on, each with its number.
    fn usb4_ports(&self) -> impl Iterator<Item = (usize, Usb4)> {
        self.usb4
            .into_iter()
            .enumerate()
            .filter_map(|(port, usb4)| Some((port, usb4?)))
    }

    /// The routers that are on, each with its port's number.
    fn routers(&self) -> impl Iterator<Item = (usize, Router)> {
        self.usb4_ports()
            .filter_map(|(port, usb4)| Some((port, usb4.router()?)))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    /// A PHY tuning value doesn't fit its field.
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
        let (hc0, hc1) = (policy.xhci0.iter(), policy.xhci1.iter());
        let mut usb2 = (hc0.clone().flat_map(|hc0| hc0.usb2))
            .chain(hc1.clone().map(|hc1| hc1.usb2))
            .flatten()
            .filter_map(|port| port.tuning)
            .chain(policy.usb4_ports().filter_map(|(_, usb4)| usb4.usb2_tuning));
        let mut usb3 = (hc0.flat_map(|hc0| hc0.usb3_ports()))
            .chain(hc1.map(|hc1| hc1.usb3))
            .flatten()
            .filter_map(|port| port.tuning);
        let fits = usb2.all(|tuning| tuning.fits()) && usb3.all(|tuning| tuning.fits());
        if !fits {
            return Err(Error::Policy);
        }
        Ok(Self { policy: *policy })
    }

    /// Before PCIe training: hide the functions the board turns off,
    /// stage the xHCI and router setup in the SMU, take the IOHC's USB
    /// PME off. Cold boot only.
    pub fn before_training(
        self,
        smn: &impl SmnAccess,
        smu: &impl SmuMessages,
    ) -> Result<Staged, Error> {
        let p = &self.policy;
        let guard = read(smn, GUARD)?;
        let router = |port: usize| p.routers().any(|(on, _)| on == port);
        for (on, strap) in [
            (p.xhci0.is_some(), STRAP_HC0),
            (p.xhci1.is_some(), STRAP_HC1),
            (router(0), STRAP_ROUTER[0]),
            (router(1), STRAP_ROUTER[1]),
        ] {
            if !on {
                hide(smn, strap)?;
            }
        }
        for (port, usb4) in p.usb4.iter().enumerate() {
            if usb4.is_none() {
                hide(smn, [STRAP_HC3, STRAP_HC4][port])?;
            }
            if !router(port) {
                bridge_off(smn, port)?;
            }
        }
        let mut stream = Stream { smu, sent: 0 };
        let skip_phy = guard.is_set(Guard::SKIP_PHY);
        if p.xhcis().next().is_some() {
            if guard.is_set(Guard::SKIP_CONTROLLERS) {
                return Err(Error::Skipped);
            }
            xhci(p, &mut stream, skip_phy)?;
        }
        let pme = smn.reg(PCI_CTRL);
        if pme.get() == u32::MAX {
            return Err(Error::Unavailable);
        }
        pme.modify(NbPciCtrl::USB_PME_DISABLE::SET);
        usb4(p, &mut stream, skip_phy)?;

        let init = init_args(p);
        // Arguments 1 and 2 are the static modes of the combo PHYs of HC0
        // (arg1[7:0]) and of the USB4 ports (arg2[7:0], arg2[15:8]).
        Ok(Staged {
            init,
            updates: stream.sent,
        })
    }
}

/// Encode the four `USB_INIT` arguments (`hosts`, `combo_lo`, `combo_hi`,
/// `ports_off`) for `policy`.
fn init_args(p: &Policy) -> [u32; 4] {
    let mut hosts = InitHosts::BIT31::SET;
    let mut ports_off = none();
    let mut combo_lo = 0u32;
    let mut combo_hi = 0u32;
    if let Some(hc0) = &p.xhci0 {
        let [ss0, ss1] = hc0.usb3_ports();
        hosts += InitHosts::XHCI0::SET;
        combo_lo |= u32::from(hc0.combo_phy.combo_phy() as u8);
        ports_off += InitPortsOff::XHCI0_PORT0.val(ss0.is_none().into())
            + InitPortsOff::XHCI0_PORT1.val(ss1.is_none().into());
    }
    if let Some(hc1) = &p.xhci1 {
        hosts += InitHosts::XHCI1::SET;
        ports_off += InitPortsOff::XHCI1.val(hc1.usb3.is_none().into());
    }
    for (port, usb4) in p.usb4_ports() {
        hosts += [InitHosts::PHY0, InitHosts::PHY1][port].val(1)
            + [InitHosts::XHCI3, InitHosts::XHCI4][port].val(1)
            + [InitHosts::ROUTER0, InitHosts::ROUTER1][port].val(usb4.router().is_some().into());
        combo_hi |= u32::from(usb4.mode.combo_phy() as u8) << (port * 8);
        ports_off +=
            [InitPortsOff::XHCI3, InitPortsOff::XHCI4][port].val((!usb4.mode.has_usb3()).into());
    }
    [hosts.value, combo_lo, combo_hi, ports_off.value]
}

impl Staged {
    /// The updates sent.
    pub fn updates(&self) -> usize {
        self.updates
    }
    /// The `USB_INIT` arguments: the controllers, the combo PHY modes,
    /// the SuperSpeed ports off.
    pub fn init(&self) -> [u32; 4] {
        self.init
    }
    /// After PCIe training: the SMU brings up the PHYs and controllers.
    /// The xHCIs and the routers' host interfaces enumerate afterwards.
    pub async fn after_training(self, smu: &impl SmuMessages) -> Result<(), Error> {
        let [a, b, c, d] = self.init;
        smu.send_async(USB_INIT, &mut [a, b, c, d, 0, 0])
            .await
            .map_err(|e| Error::Smu(self.updates, e))
    }
}

fn read<R: RegisterLongName>(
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

/// Hide the PCIe tunnel bridge of USB4 port `port`.
fn bridge_off(smn: &impl SmnAccess, port: usize) -> Result<(), Error> {
    read(smn, TUNNEL_BRIDGE[port])?;
    smn.reg(TUNNEL_BRIDGE[port])
        .modify(BridgeControl::BRIDGE_DIS::SET + BridgeControl::CFG_DIS::SET);
    Ok(())
}

/// No field of a register: what a sum of fields starts from, and an
/// update that changes nothing.
fn none<R: RegisterLongName>() -> FieldValue<u32, R> {
    FieldValue::<u32, R>::new(0, 0, 0)
}

/// The fields of one update.
fn all<R: RegisterLongName>(
    fields: impl IntoIterator<Item = FieldValue<u32, R>>,
) -> FieldValue<u32, R> {
    fields.into_iter().fold(none(), |all, field| all + field)
}

struct Stream<'a, M> {
    smu: &'a M,
    sent: usize,
}
impl<M: SmuMessages> Stream<'_, M> {
    fn send(&mut self, id: u32, mut args: [u32; ARGUMENT_COUNT]) -> Result<(), Error> {
        self.smu
            .send(id, &mut args)
            .map_err(|e| Error::Smu(self.sent, e))?;
        self.sent += 1;
        Ok(())
    }
    /// Write `field` of `reg` in `host`.
    fn write<R: RegisterLongName>(
        &mut self,
        host: Host,
        reg: UsbReg<R>,
        field: FieldValue<u32, R>,
    ) -> Result<(), Error> {
        self.send(CONFIG_UPDATE, update::write(host, reg, field))
    }
    /// Run `operation` on `host`.
    fn run(&mut self, host: Host, operation: Operation, operand: u32) -> Result<(), Error> {
        self.send(CONFIG_UPDATE, update::operation(host, operation, operand))
    }
}

/// What the updates say of one xHCI's ports.
#[derive(Clone, Copy)]
struct Ports {
    off: FieldValue<u32, PortDisable::Register>,
    /// Over-current input nibble per port (`0xf` when unconnected).
    over_current: FieldValue<u32, OverCurrent::Register>,
    /// No SuperSpeed port held at Gen 1.
    gen1: FieldValue<u32, PortControl::Register>,
}
impl Ports {
    /// Of an xHCI's USB 2.0 and SuperSpeed ports, by whether each is on and
    /// its optional over-current input.
    fn new(usb2: &[bool], usb3: &[bool], oc: impl IntoIterator<Item = Option<OcPin>>) -> Self {
        /// An over-current nibble that names no input.
        const NO_INPUT: u32 = 0xf;
        Self {
            off: all(usb2
                .iter()
                .enumerate()
                .map(|(n, on)| usb2_off(n).val((!on).into()))
                .chain(
                    usb3.iter()
                        .enumerate()
                        .map(|(n, on)| usb3_off(n).val((!on).into())),
                )),
            over_current: all(oc
                .into_iter()
                .enumerate()
                .map(|(n, pin)| over_current(n).val(pin.map_or(NO_INPUT, |pin| pin as u32)))),
            gen1: all((0..usb3.len()).map(|n| force_gen1(n).val(0))),
        }
    }
    fn of_hc0(hc0: &Xhci0) -> Self {
        let usb3 = hc0.usb3_ports();
        let oc = hc0
            .usb2
            .into_iter()
            .map(|port| port.and_then(|p| p.oc))
            .chain(usb3.into_iter().map(|port| port.and_then(|p| p.oc)));
        Self::new(
            &hc0.usb2.map(|port| port.is_some()),
            &usb3.map(|port| port.is_some()),
            oc,
        )
    }
    fn of_hc1(hc1: &Xhci1) -> Self {
        let oc = [hc1.usb2.and_then(|p| p.oc), hc1.usb3.and_then(|p| p.oc)];
        Self::new(&[hc1.usb2.is_some()], &[hc1.usb3.is_some()], oc)
    }
    /// Of a USB4 port's xHCI: USB 2.0 is on; SuperSpeed is off in `DpOnly`.
    fn of_usb4(usb4: &Usb4) -> Self {
        let has_usb3 = usb4.mode.has_usb3();
        Self::new(&[true], &[has_usb3], [usb4.usb2_oc, usb4.mode.usb3_oc()])
    }
}

/// What every xHCI that is on needs, whatever the board.
fn common(s: &mut Stream<'_, impl SmuMessages>, host: Host) -> Result<(), Error> {
    s.write(host, RAS_CONTROL, RasControl::BIT8::SET)?;
    for port in 0..2 {
        s.write(host, LANE_168000.at(port, 0x400), Lane168000::BIT0::SET)?;
    }
    for port in 0..2 {
        s.write(host, LANE_168040.at(port, 0x400), Lane168040::BIT20::SET)?;
    }
    s.write(host, PHY_PORT_CONTROL, PortControl::PORT_SELECT.val(0))?;
    for port in 0..2 {
        s.write(host, PHY_12478C.at(port, 0x400), Phy12478c::BIT0::SET)?;
        s.write(host, PHY_124790.at(port, 0x400), Phy124790::BIT0::SET)?;
    }
    for port in 0..2 {
        s.write(host, PHY_124788.at(port, 0x400), Phy124788::BIT3::SET)?;
    }
    s.write(host, XHCI_C1B0, XhciC1b0::BIT29::SET)?;
    s.write(host, SPARSE, Sparse::BIT18::CLEAR)?;
    s.write(host, XHCI_C608, XhciC608::BITS31_18.val(0xc05))?;
    s.write(host, XHCI_C604, XhciC604::BIT2::SET)
}

/// What goes to every xHCI that is on, and the ports and PHYs of HC0 and
/// HC1.
fn xhci(p: &Policy, s: &mut Stream<'_, impl SmuMessages>, skip_phy: bool) -> Result<(), Error> {
    let controllers = [
        p.xhci0.map(|hc0| (Host::XHCI0, Ports::of_hc0(&hc0))),
        p.xhci1.map(|hc1| (Host::XHCI1, Ports::of_hc1(&hc1))),
    ];
    let on = || controllers.into_iter().flatten();
    for (host, _) in on() {
        common(s, host)?;
    }
    for (host, ports) in on() {
        s.write(host, PORT_DISABLE, ports.off)?;
    }
    for (host, ports) in on() {
        s.write(host, OVER_CURRENT, ports.over_current)?;
    }
    let polarity = PortControl::OVER_CURRENT_LOW.val(p.over_current_low.into());
    for host in p.xhcis() {
        s.write(host, PORT_CONTROL, polarity)?;
    }
    // The update of the DeviceRemovable bits, which names no port.
    for (host, _) in on() {
        s.write(host, REMOVABLE, none())?;
    }
    for (host, ports) in on() {
        s.write(host, PORT_CONTROL, ports.gen1)?;
    }
    for host in p.xhcis() {
        s.write(host, SPARSE, Sparse::ENABLE::SET)?;
    }
    let tuned = |port: Option<Usb2Port>| port.and_then(|port| port.tuning);
    if let Some(hc0) = &p.xhci0 {
        for (port, tuning) in hc0.usb2.into_iter().map(tuned).enumerate() {
            usb2_phy(s, Host::XHCI0, port, tuning)?;
        }
    }
    if let Some(hc1) = &p.xhci1 {
        usb2_phy(s, Host::XHCI1, 0, tuned(hc1.usb2))?;
    }
    let tuned = |port: Option<Usb3Port>| port.and_then(|port| port.tuning);
    if let Some(hc0) = &p.xhci0 {
        let usb3 = hc0.usb3_ports();
        for (port, tuning) in usb3.into_iter().map(tuned).enumerate() {
            usb3_termination(s, Host::XHCI0, port, tuning)?;
        }
        for (port, tuning) in usb3.into_iter().map(tuned).enumerate() {
            usb3_vboost(s, Host::XHCI0, port, tuning)?;
        }
    }
    if let Some(hc1) = &p.xhci1 {
        usb3_termination(s, Host::XHCI1, 0, tuned(hc1.usb3))?;
        usb3_vboost(s, Host::XHCI1, 0, tuned(hc1.usb3))?;
    }
    if !skip_phy {
        // HC0's combo PHY (1) and standalone PHY (2), HC1's PHY.
        if p.xhci0.is_some() {
            s.run(Host::XHCI0, Operation::PHY_FIRMWARE, 1)?;
            s.run(Host::XHCI0, Operation::PHY_FIRMWARE, 2)?;
        }
        if p.xhci1.is_some() {
            s.run(Host::XHCI1, Operation::PHY_FIRMWARE, 2)?;
        }
    }
    if p.xhci0.is_some() {
        // The DDI mode of the combo PHY: 0, USB.
        s.run(Host::XHCI0, MODE, 0)?;
    }
    if p.xhci0.is_some_and(|hc0| hc0.pd_interrupt) {
        s.run(Host::XHCI0, PD_INTERRUPT, 1)?;
    }
    Ok(())
}

/// Tune USB 2.0 port `port` of `host`, if the board does.
fn usb2_phy(
    s: &mut Stream<'_, impl SmuMessages>,
    host: Host,
    port: usize,
    tuning: Option<Usb2Phy>,
) -> Result<(), Error> {
    let Some(tuning) = tuning else { return Ok(()) };
    s.write(
        host,
        USB2_CONTROL0.at(port, 0x400),
        values(&tuning.control0()),
    )?;
    s.write(
        host,
        USB2_CONTROL1.at(port, 0x400),
        values(&tuning.control1()),
    )
}

/// The termination of SuperSpeed port `port` of `host`, if the board
/// tunes it.
fn usb3_termination(
    s: &mut Stream<'_, impl SmuMessages>,
    host: Host,
    port: usize,
    tuning: Option<Usb3Phy>,
) -> Result<(), Error> {
    let Some(tuning) = tuning else { return Ok(()) };
    s.write(
        host,
        USB3_TERMINATION.at(port, 0x400),
        values(&tuning.termination()),
    )
}

/// Select the PHY of SuperSpeed port `port` of `host`, then its vboost,
/// if the board tunes it.
fn usb3_vboost(
    s: &mut Stream<'_, impl SmuMessages>,
    host: Host,
    port: usize,
    tuning: Option<Usb3Phy>,
) -> Result<(), Error> {
    let Some(tuning) = tuning else { return Ok(()) };
    s.write(
        host,
        PORT_CONTROL,
        PortControl::PORT_SELECT.val(port as u32),
    )?;
    s.write(host, USB3_TUNE, values(&tuning.vboost()))
}

/// The ports of HC3 and HC4, the routers and the USB4 ports' PHYs, of
/// the USB4 ports that are on.
fn usb4(p: &Policy, s: &mut Stream<'_, impl SmuMessages>, skip_phy: bool) -> Result<(), Error> {
    for (port, usb4) in p.usb4_ports() {
        let ports = Ports::of_usb4(&usb4);
        s.write(USB4_XHCIS[port], PORT_DISABLE, ports.off)?;
    }
    for (port, usb4) in p.usb4_ports() {
        let ports = Ports::of_usb4(&usb4);
        s.write(USB4_XHCIS[port], OVER_CURRENT, ports.over_current)?;
    }
    for (port, usb4) in p.usb4_ports() {
        let ports = Ports::of_usb4(&usb4);
        s.write(USB4_XHCIS[port], PORT_CONTROL, ports.gen1)?;
    }
    // Every tunnel on and every adapter shown.
    for (port, _) in p.routers() {
        s.write(
            ROUTERS[port],
            TUNNEL_OFF,
            TunnelOff::USB3::CLEAR + TunnelOff::PCIE::CLEAR + TunnelOff::DP::CLEAR,
        )?;
    }
    for (port, _) in p.routers() {
        s.write(
            ROUTERS[port],
            ADAPTER_HIDE,
            AdapterHide::USB3::CLEAR
                + AdapterHide::PCIE::CLEAR
                + AdapterHide::DP0::CLEAR
                + AdapterHide::DP1::CLEAR,
        )?;
    }
    // TxFFE: preset 0 chosen in mode 0, the PHY firmware's default.
    for (port, _) in p.routers() {
        s.run(ROUTERS[port], MODE, 0)?;
    }
    for (port, _) in p.routers() {
        s.write(ROUTERS[port], ROUTER_D8264, RouterD8264::GEN3::SET)?;
        s.write(ROUTERS[port], ROUTER_D8270, RouterD8270::GEN3::SET)?;
    }
    for (port, usb4) in p.usb4_ports() {
        usb2_phy(s, USB4_XHCIS[port], 0, usb4.usb2_tuning)?;
    }
    if !skip_phy {
        for (port, _) in p.usb4_ports() {
            s.run(PHYS[port], Operation::PHY_FIRMWARE, 3)?;
        }
    }
    for (port, _) in p.usb4_ports().filter(|(_, usb4)| usb4.pd_interrupt) {
        s.run(PHYS[port], PD_INTERRUPT, 1)?;
    }
    for (port, _) in p.routers().filter(|(_, router)| router.p4_power_gating) {
        s.run(ROUTERS[port], P4_POWER_GATING, 1)?;
    }
    for (port, _) in p.routers() {
        s.run(ROUTERS[port], GEN3_LINK, 1)?;
    }
    if p.routers().next().is_some() {
        // Debug streaming stays on.
        s.run(ROUTERS[0], DEBUG_STREAMING, 0)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dp_only_disables_combo_superspeed_ports() {
        let hc0 = Xhci0 {
            combo_phy: Xhci0ComboMode::DpOnly,
            ..Xhci0::DEFAULT
        };
        let usb4 = Usb4 {
            mode: Usb4Mode::DpOnly,
            ..Usb4::DEFAULT
        };
        let policy = Policy {
            xhci0: Some(hc0),
            xhci1: None,
            usb4: [Some(usb4), None],
            over_current_low: false,
        };
        let [hosts, combo_lo, combo_hi, ports_off] = init_args(&policy);
        assert_eq!(hosts & InitHosts::ROUTER0::SET.value, 0);
        assert_eq!(combo_lo, ComboPhyMode::DpOnly as u32);
        assert_eq!(combo_hi, ComboPhyMode::DpOnly as u32);
        assert_eq!(
            ports_off,
            (InitPortsOff::XHCI0_PORT0::SET + InitPortsOff::XHCI3::SET).value
        );
        assert_eq!(Ports::of_hc0(&hc0).off.value, usb3_off(0).val(1).value);
        assert_eq!(Ports::of_usb4(&usb4).off.value, usb3_off(0).val(1).value);
    }
}
