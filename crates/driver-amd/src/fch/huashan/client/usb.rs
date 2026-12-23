//! One xHCI function with four ports per bus.

use super::Die;
use crate::fch::huashan::usb::{
    GROUP_CONTAINER, GROUP_CONTROLLER, Usb3Ports, config_update, finish, program_gen1,
};
use crate::fch::{FchHw, hide_nbif_function};
use crate::nbio::nbif::func_strap0;
use crate::smu::{Error as SmuError, SmuMessages};
use crate::window::Window;

const GROUP_PHY: u32 = 0x0100_0002;
const OC_MAP: u32 = crate::fch::huashan::usb::OC_MAP[0];
const PORT_CONTROL: u32 = crate::fch::huashan::usb::PORT_CONTROL[0];
const PORT_GEN1_BASE: u32 = crate::fch::huashan::usb::PORT_GEN1_BASE[0];
const XHCI_STRAP: u32 = 0x1080_0000 + func_strap0(0, 3);
const PORT_DISABLE: u32 = 0x16d8_0128;
const PORT_STATUS: u32 = 0x16d8_0108;

/// The four USB2/USB3 ports on a client Huashan controller, in port order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Ports(u32);

impl Ports {
    pub const NONE: Self = Self(0);

    /// Each mask addresses the four logical ports, low bit first.
    pub const fn from_masks(usb2: u8, usb3: u8) -> Option<Self> {
        if usb2 | usb3 <= 0x0f {
            Some(Self((usb3 as u32) << 16 | usb2 as u32))
        } else {
            None
        }
    }
}

/// Policy of the client Huashan xHCI. `None` in [`reset`] hides it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Policy {
    pub disabled: Ports,
    pub removable: Ports,
    /// Packed over-current selectors for registers 120h and 124h.
    pub oc_map: (u32, u8),
    pub oc_polarity: OverCurrentPolarity,
    pub force_gen1: Usb3Ports,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OverCurrentPolarity {
    ActiveHigh,
    ActiveLow,
}

/// Client xHCI pre-init, FchHuashanPei 21073ef1-ff66-41ff-9bf4-a3e936db1901
/// VA 0x09dc7ac4 (08h…/2xh predicates in the caller).
const PRE_INIT: &[(u32, u32, u32, u32)] = &[
    (0x16d8_0118, 0x100, 0x100, GROUP_CONTAINER),
    (0x16d8_0020, 0x8, 0x8, GROUP_CONTAINER),
    (0x16d6_0008, 0x4, 0x4, GROUP_CONTAINER),
    (0x16d2_003c, 0x210, 0x3c0, GROUP_PHY),
    (0x16c0_d000, 0xff00, 0x2100, GROUP_CONTROLLER),
    (0x16c0_d080, 0xff00, 0x2100, GROUP_CONTROLLER),
    (0x16c0_d100, 0xff00, 0x2100, GROUP_CONTROLLER),
    (0x16c0_d180, 0xff00, 0x2100, GROUP_CONTROLLER),
    (0x16c0_c12c, 0x40000, 0, GROUP_CONTROLLER),
    (0x16c0_d020, 0xe000000, 0xe000000, GROUP_CONTROLLER),
    (0x16c0_d0a0, 0xe000000, 0xe000000, GROUP_CONTROLLER),
    (0x16c0_d120, 0xe000000, 0xe000000, GROUP_CONTROLLER),
    (0x16c0_d1a0, 0xe000000, 0xe000000, GROUP_CONTROLLER),
    (0x16c0_c60c, 0x10000, 0x10000, GROUP_CONTROLLER),
];

/// PEI af48 on the client I/O die. The S3 exit path also requires live
/// xHCI status [9:8] = 3; an S3 wake without that status takes the cold path.
/// `capsule_update` is the other vendor entry to that same check.
pub(super) fn reset(
    hw: &impl FchHw,
    smu: &(impl SmuMessages + ?Sized),
    die: Die,
    policy: Option<&Policy>,
    wake: super::Wake,
) -> Result<(), SmuError> {
    let smn = hw.smn_window();
    let Some(policy) = policy else {
        hide_nbif_function(&smn, XHCI_STRAP);
        return Ok(());
    };
    let resume = (crate::fch::tasks::reset::resume_sleep_type(hw) == 3
        || wake == super::Wake::CapsuleUpdate)
        && smn.read32(PORT_STATUS) & 0x300 == 0x300;
    if die.xhci_a0_workaround {
        use crate::fch::acpimmio::{MISC_CLK_CNTL1, MiscClkCntl1};
        use tock_registers::interfaces::ReadWriteable;
        hw.acpi()
            .at(MISC_CLK_CNTL1)
            .modify(MiscClkCntl1::USB_WORKAROUND::SET);
    }
    let send = |reg, mask, data, group| config_update(smu, reg, mask, data, group);
    for &(reg, mask, data, group) in PRE_INIT {
        send(reg, mask, data, group)?;
    }
    // Port zero on each bus cannot be disabled, and USB2 ports 4/5
    // do not exist on this controller.
    let disabled = policy.disabled.0 & !0x1_0001 | 0x30;
    send(PORT_DISABLE, 0xf_003f, disabled, GROUP_CONTAINER)?;
    send(PORT_CONTROL, 0xf, 4, GROUP_CONTAINER)?;
    send(OC_MAP, u32::MAX, policy.oc_map.0, GROUP_CONTAINER)?;
    send(OC_MAP + 4, 0xff, policy.oc_map.1.into(), GROUP_CONTAINER)?;
    send(0x16d8_0114, 0xf_003f, policy.removable.0, GROUP_CONTAINER)?;
    send(
        PORT_CONTROL,
        1 << 8,
        u32::from(policy.oc_polarity == OverCurrentPolarity::ActiveLow) << 8,
        GROUP_CONTAINER,
    )?;
    program_gen1(
        smu,
        PORT_CONTROL,
        PORT_GEN1_BASE,
        4,
        policy.force_gen1.mask(),
    )?;
    if !resume {
        send(0, 0, 0, 0xc000_0001)?;
    }
    finish(smu, resume)
}
