//! The DSDT the X60 and X61 share around the UltraBase dock.
extern crate alloc;
use super::dock;
use crate::h8::H8Config;
use crate::h8_acpi::{self, ec};
use alloc::vec::Vec;
use fstart_acpi::PcNamespace;
use fstart_acpi_macros::acpi_dsl;

/// Board DSDT: sleep/wake hooks, the UltraBase dock, the EC wake GPE and
/// the H8 EC surface, with hotkey brightness through the IGD. `tco_base` is
/// the TCO mailbox the dock's `_DCK` asks the SMI handler through.
pub fn dsdt_aml<N: PcNamespace>(h8: &H8Config, tco_base: u16) -> Vec<u8> {
    // Dock commands use the TCO mailbox, not an unbacked AML SMIF variable
    // or an I/O trap/GNVS channel.
    let mut out: Vec<u8> = acpi_dsl! {
        Scope("\\") {
            Method("_PTS", 1, NotSerialized) {
                #{const path 5 ec::<N>().child("MUTE")}(1u32);
                #{const path 5 ec::<N>().child("USBP")}(0u32);
                #{const path 5 ec::<N>().child("RADI")}(0u32);
                #{const path 6 ec::<N>().child("HKEY").child("MHKC")}(0u32);
            }
            Method("_WAK", 1, NotSerialized) {
                #{const path 6 ec::<N>().child("HKEY").child("MHKC")}(1u32);
                #{const path 6 ec::<N>().child("HKEY").child("WAKE")}(Arg0);
                Return(Package(0u32, 0u32));
            }
        }
    }
    .into();
    out.extend(dock_aml(tco_base));
    out.extend(h8_acpi::wake_gpe_aml::<N>(h8, true));
    out.extend(h8_acpi::dsdt_aml_with_brightness::<N>(
        h8,
        &h8_acpi::igd_brightness::<N>(),
    ));
    out.extend(ec_queries_aml::<N>());
    out
}

/// The dock's ACPI device: `\_SB.DOCK` reports the DLPC switch state, and
/// its `_DCK` asks the board's SMI handler through the ICH TCO mailbox at
/// `tco_base` (PMBASE + 0x60), which [`dock::smm_dock_command`] answers.
fn dock_aml(tco_base: u16) -> Vec<u8> {
    // `_DCK` writes the mailbox commands as literals.
    const _: () = assert!(dock::SMI_DOCK_CONNECT == 1 && dock::SMI_DOCK_DISCONNECT == 2);
    let dlpc_switch = dock::DLPC_SWITCH;
    acpi_dsl! {
        Scope(#{const "\\_SB_"}) {
            OperationRegion("DLPC", SystemIO, #{word dlpc_switch}, 0x01u32);
            Field("DLPC", ByteAcc, NoLock, Preserve) {
                , 3,
                DSTA, 1,
            }
            OperationRegion("TCOX", SystemIO, #{word tco_base}, 0x20u32);
            Field("TCOX", ByteAcc, NoLock, Preserve) {
                Offset(0x02),
                TDIN, 8,
                TDOT, 8,
            }
            Device("DOCK") {
                Name("_HID", "ACPI0003");
                Name("_UID", 0u32);
                Name("_PCL", Package(#{const "\\_SB_"}));
                Method("_DCK", 1, Serialized) {
                    If (Arg0) {
                        TDIN = 1u32;
                    } Else {
                        TDIN = 2u32;
                    }
                    Return(TDOT);
                }
                Method("_PSR", 0, NotSerialized) {
                    Return(DSTA);
                }
                Method("_STA", 0, NotSerialized) {
                    Return(DSTA);
                }
            }
        }
    }
    .into()
}

/// The EC queries of the vendor DSDT around the dock: `_Q18` is the Fn-F9
/// undock hotkey, `_Q37`/`_Q58` dock attach, `_Q50` undock. They open the
/// EC's scope, so they follow the H8's own AML.
fn ec_queries_aml<N: PcNamespace>() -> Vec<u8> {
    acpi_dsl! {
        Scope(#{const path 4 ec::<N>()}) {
            Method("_Q18", 0, NotSerialized) { #{const "^HKEY.RHK_"}(0x09u32); }
            Method("_Q37", 0, NotSerialized) { Notify(#{const "\\_SB_.DOCK"}, 0u32); }
            Method("_Q50", 0, NotSerialized) { Notify(#{const "\\_SB_.DOCK"}, 3u32); }
            Method("_Q58", 0, NotSerialized) { Notify(#{const "\\_SB_.DOCK"}, 0u32); }
        }
    }
    .into()
}
