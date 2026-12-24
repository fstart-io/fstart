// SPDX-License-Identifier: MIT OR Apache-2.0
//! What the vendor firmware of the Tacoma FCH does at ReadyToBoot, for the
//! flow's late hooks: the USB controllers' wake events ([`usb_wake`]) and
//! the USB NBIF straps ([`usb_straps`]).
use super::usb::{Error, Policy, STRAP_HC0, STRAP_HC1, STRAP_HC3, STRAP_HC4};
use crate::fch::smi;
use crate::smn::{SmnAccess, SmnReg};
use crate::window::Window;
use tock_registers::{
    RegisterLongName,
    fields::{Field, FieldValue},
    interfaces::{ReadWriteable, Readable, Writeable},
    register_bitfields,
};

/// The GPE the PME of HC0 and HC1 raises once [`usb_wake`] ran (SCI
/// sources 56 and 57), for the tables' `_PRW` and GPE handler.
pub const XHCI_USB3_WAKE_GPE: u8 = 0x19;
/// The GPE of the USB4 ports' PME, of their xHCIs (HC3, HC4) and their
/// PCIe tunnel bridges (SCI sources 61 and 62).
pub const XHCI_USB4_WAKE_GPE: u8 = 0x1a;

/// The SCI sources [`usb_wake`] maps, each with its GPE: the USB4 ports'
/// only if `usb4`.
fn wake_sources(usb4: bool) -> impl Iterator<Item = (u8, u8)> {
    [(56, XHCI_USB3_WAKE_GPE), (57, XHCI_USB3_WAKE_GPE)]
        .into_iter()
        .chain(
            [(61, XHCI_USB4_WAKE_GPE), (62, XHCI_USB4_WAKE_GPE)]
                .into_iter()
                .filter(move |_| usb4),
        )
}

/// The bits of the GPEs of [`wake_sources`], set, in a register with a bit
/// per GPE.
fn wake_gpes<R: RegisterLongName>(usb4: bool) -> FieldValue<u32, R> {
    wake_sources(usb4).fold(FieldValue::<u32, R>::none(), |gpes, (_, gpe)| {
        gpes + Field::<u32, R>::new(1, gpe.into()).val(1)
    })
}

/// ReadyToBoot: the USB controllers' PME as SCIs, level-triggered and
/// active high: HC0's and HC1's on [`XHCI_USB3_WAKE_GPE`], and, if the
/// board has a USB4 port, the USB4 ports' on [`XHCI_USB4_WAKE_GPE`].
pub fn usb_wake(acpi: &impl Window, policy: &Policy) {
    let usb4 = policy.usb4.iter().any(Option::is_some);
    acpi.at(smi::SCI_LEVEL).modify(wake_gpes(usb4));
    acpi.at(smi::SCI_TRIGGER).modify(wake_gpes(usb4));
    for (source, gpe) in wake_sources(usb4) {
        smi::map_sci(acpi, source, gpe);
    }
}

register_bitfields![u32,
    /// An NBIF function's strap 0 + 08h, 32 bits. Not publicly named.
    Strap2 [
        BITS26_24 OFFSET(24) NUMBITS(3) []
    ],
    /// An NBIF function's strap 0 + 1Ch, 32 bits. Not publicly named.
    Strap7 [
        BITS15_5 OFFSET(5) NUMBITS(11) []
    ]
];

/// ReadyToBoot: the two fields cleared in the straps of each USB function
/// (HC0, HC1, HC3 and HC4).
pub fn usb_straps(smn: &impl SmnAccess) -> Result<(), Error> {
    for strap in [STRAP_HC0, STRAP_HC1, STRAP_HC3, STRAP_HC4] {
        let strap2 = smn.reg(SmnReg::<Strap2::Register>::new(strap.address() + 0x08));
        let value = strap2.extract();
        if value.get() == u32::MAX {
            return Err(Error::Unavailable);
        }
        strap2.modify_no_read(value, Strap2::BITS26_24::CLEAR);
        let strap7 = smn.reg(SmnReg::<Strap7::Register>::new(strap.address() + 0x1c));
        let value = strap7.extract();
        if value.get() == u32::MAX {
            return Err(Error::Unavailable);
        }
        strap7.modify_no_read(value, Strap7::BITS15_5::CLEAR);
    }
    Ok(())
}

/// Clear `MISCx40.IGNORE_FCH_COPY` so the FCH latches `T_POWER_ON` values
/// copied from PCIe root ports after enumeration.
pub fn enable_clkreq_fch_copy(acpi: &impl Window) {
    use crate::fch::acpimmio::{MISC_CLK_CNTL1, MiscClkCntl1};
    acpi.at(MISC_CLK_CNTL1)
        .modify(MiscClkCntl1::IGNORE_FCH_COPY::CLEAR);
}
