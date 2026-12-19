//! Platform-wide `\_SB._OSC` (ACPI 6.5 §6.2.11.2).

use alloc::vec::Vec;
use tock_registers::{fields::FieldValue, register_bitfields};

use crate::acpi_dsl;

register_bitfields![u32,
    /// Control field of the PCI host bridge `_OSC`: the third DWORD (offset
    /// 8, 32 bits) of its capabilities buffer, the features the OS asks to
    /// control natively (PCI Firmware Specification 3.3 §4.5.1).
    pub PciControl [
        NATIVE_HOT_PLUG OFFSET(0) NUMBITS(1) [],
        SHPC_HOT_PLUG OFFSET(1) NUMBITS(1) [],
        PME OFFSET(2) NUMBITS(1) [],
        AER OFFSET(3) NUMBITS(1) [],
        /// The PCI Express capability structure.
        CAPABILITY OFFSET(4) NUMBITS(1) [],
        LTR OFFSET(5) NUMBITS(1) [],
        DPC OFFSET(7) NUMBITS(1) []
    ],
    /// Control field of the USB `_OSC`: the third DWORD (offset 8, 32 bits)
    /// of its capabilities buffer, what the OS asks to set up across USB4
    /// links with its own connection manager (ACPI 6.5 §6.2.11.3).
    pub Usb4Control [
        USB_TUNNELING OFFSET(0) NUMBITS(1) [],
        DISPLAYPORT_TUNNELING OFFSET(1) NUMBITS(1) [],
        PCIE_TUNNELING OFFSET(2) NUMBITS(1) [],
        /// Links to another host.
        INTER_DOMAIN OFFSET(3) NUMBITS(1) []
    ]
];

/// `\_SB._OSC` with the answer every platform gives under the platform-wide
/// UUID, around what one platform adds: `$guard` runs before the
/// capabilities buffer is read, `$uuids` answers further UUIDs.
macro_rules! sb_osc {
    ($serialized:ident, { $($guard:tt)* }, { $($uuids:tt)* }) => {
        acpi_dsl! {
            Method("_OSC", 4, $serialized) {
                $($guard)*
                CreateDwordField(Arg3, 0u8, "CDW1");
                If (Arg0 == ToUUID("0811b06e-4a27-44f9-8d60-3cbbc22e7b48")) {
                    If (Arg1 != 1u8) {
                        CDW1 = CDW1 | 8u8;
                    }
                    Return(Arg3);
                }
                $($uuids)*
                CDW1 = CDW1 | 4u8;
                Return(Arg3);
            }
        }
    };
}

/// `\_SB._OSC` for an OS-first platform: every capability the OS offers
/// (CPPC, CPPC2, APEI, ...) is granted by returning its CDW2 unchanged; a
/// foreign UUID sets "unrecognized UUID", a revision other than 1
/// "unrecognized revision". Place it in `\_SB`.
pub fn platform_osc() -> &'static [u8] {
    &sb_osc!(NotSerialized, {}, {})
}

/// [`platform_osc`] for a platform with USB4 host routers that the OS runs.
/// The method answers the USB UUID as well, under which the OS asks what
/// its connection manager may set up, and grants these `controls` only: a
/// platform whose routers cannot tunnel PCIe leaves that out, and the OS is
/// told that its request was masked.
///
/// The method creates named objects, so it is serialized.
pub fn platform_osc_with_usb4(controls: FieldValue<u32, Usb4Control::Register>) -> Vec<u8> {
    let controls = controls.value;
    sb_osc!(
        Serialized,
        {
            // No status DWORD to report in: answer with one that says
            // "failure".
            If (SizeOf(Arg3) < 4u8) { Return(Buffer(2u8, 0u8, 0u8, 0u8)); }
        },
        {
            // Revision 1 has three DWORDs. A later one may add DWORDs but
            // keeps these, so a longer buffer is answered: with the
            // controls of revision 1 and with nothing of what follows
            // them. A revision that is not 1 is reported and answered the
            // same way. A buffer without the three DWORDs, or shorter
            // than the count of DWORDs the OS passes (ACPI 6.5 §6.2.11),
            // is a failure.
            If (Arg0 == ToUUID("23a0d13a-26ab-486c-9c5f-0ffa525a575a")) {
                If ((Arg2 < 3u8)
                    || (SizeOf(Arg3) < 12u8)
                    || (SizeOf(Arg3) < (Arg2 * 4u8)))
                {
                    CDW1 = CDW1 | 2u8;
                    Return(Arg3);
                }
                If (Arg1 != 1u8) { CDW1 = CDW1 | 8u8; }
                CreateDwordField(Arg3, 8u8, "CDW3");
                Local0 = CDW3;
                CDW3 = CDW3 & #{dword controls};
                If (Local0 != CDW3) { CDW1 = CDW1 | 16u8; }
                Local1 = 12u8;
                While (Local1 < SizeOf(Arg3)) {
                    If (DeRefOf(Index(Arg3, Local1)) != 0u8) {
                        Arg3[Local1] = 0u8;
                        CDW1 = CDW1 | 16u8;
                    }
                    Local1++;
                }
                Return(Arg3);
            }
        }
    )
    .into()
}

/// PCI host bridge _OSC (PCI Firmware specification): grant only the
/// `controls` the platform supports natively, never an unconditional
/// pass-through. This is stateless for query and commit; unknown
/// UUID/revision or malformed classic three-DWORD requests return protocol
/// errors, not AML field faults.
pub fn pci_host_osc(controls: FieldValue<u32, PciControl::Register>) -> Vec<u8> {
    let controls = controls.value;
    acpi_dsl! {
        Method("_OSC", 4, Serialized) {
            If (SizeOf(Arg3) < 4u8) { Name("BADR",Buffer(2u8,0u8,0u8,0u8)); Return(BADR); }
            CreateDwordField(Arg3,0u8,"CDW1");
            If (Arg0 != ToUUID("33db4d5b-1ff7-401c-9657-7441c03dd766")) {
                CDW1 = CDW1 | 4u8; Return(Arg3);
            }
            If (Arg1 != 1u8) { CDW1 = CDW1 | 8u8; Return(Arg3); }
            If ((Arg2 != 3u8) || (SizeOf(Arg3) < 12u8)) {
                CDW1 = CDW1 | 2u8; Return(Arg3);
            }
            CreateDwordField(Arg3,8u8,"CDW3");
            Local0 = CDW3;
            CDW3 = CDW3 & #{dword controls};
            If (Local0 != CDW3) { CDW1 = CDW1 | 16u8; }
            Return(Arg3);
        }
    }
    .into()
}
