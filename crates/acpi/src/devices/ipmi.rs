//! IPMI KCS system interface: the `IPI0001` device and the SPMI table.

use alloc::vec::Vec;

use acpi_tables::Aml;
use acpi_tables::sdt::Sdt;

/// A BMC's KCS interface in system I/O space.
#[derive(Debug, Clone, Copy)]
pub struct IpmiKcsAcpi {
    /// Data register port; status/command is `port + spacing`.
    pub port: u16,
    /// Register spacing in bytes: 1, 4 or 16.
    pub spacing: u8,
    /// `_UID` of the device, repeated in the SPMI table.
    pub uid: u8,
    /// IPMI specification revision in BCD (0x0200 for IPMI 2.0).
    pub spec_revision: u16,
}

/// SPMI interface type: Keyboard Controller Style.
const INTERFACE_KCS: u8 = 1;
/// SPMI revision 5 (IPMI 2.0).
const SPMI_REVISION: u8 = 5;
const SPMI_LEN: u32 = 65;

impl IpmiKcsAcpi {
    /// Corresponding SMBIOS Type 38 (IPMI Device Information) descriptor.
    pub const fn smbios(&self) -> crate::smbios::IpmiDeviceInfo {
        crate::smbios::IpmiDeviceInfo::kcs(self.port, self.spacing, self.spec_revision)
    }

    /// `Device(SPMI)`, for the scope of the bus that decodes the ports (LPC).
    pub fn dsdt_aml(&self) -> Vec<u8> {
        let data = u64::from(self.port);
        let status = data + u64::from(self.spacing);
        let uid = u64::from(self.uid);
        let revision = u64::from(self.spec_revision);
        fstart_acpi_macros::acpi_dsl! {
            Device("SPMI") {
                Name("_HID", "IPI0001");
                Name("_UID", #{byte uid});
                Method("_STA", 0, NotSerialized) { Return(0x0Fu8); }
                Name("_CRS", ResourceTemplate {
                    IO(#{word data}, #{word data}, 0x01u8, 0x01u8);
                    IO(#{word status}, #{word status}, 0x01u8, 0x01u8);
                });
                // Interface type and IPMI revision.
                Method("_IFT", 0, NotSerialized) { Return(0x01u8); }
                Method("_SRV", 0, NotSerialized) { Return(#{word revision}); }
            }
        }
        .into()
    }

    /// The Service Processor Management Interface table.
    pub fn spmi(&self) -> Vec<u8> {
        let mut spmi = Sdt::new(
            *b"SPMI",
            SPMI_LEN,
            SPMI_REVISION,
            crate::OEM_ID,
            crate::OEM_TABLE_ID,
            crate::OEM_REVISION,
        );
        spmi.write_u8(36, INTERFACE_KCS);
        // Reserved, must be 1.
        spmi.write_u8(37, 1);
        spmi.write_u16(38, self.spec_revision);
        // No SCI/GPE or APIC interrupt (interrupt type, GPE, PCI flag, GSI
        // stay 0): the OS polls.
        // Base address: GAS in system I/O, byte access; the bit offset holds
        // the register spacing.
        spmi.write_u8(48, 1);
        spmi.write_u8(49, 8);
        spmi.write_u8(50, self.spacing.saturating_mul(8));
        spmi.write_u8(51, 1);
        spmi.write_u64(52, u64::from(self.port));
        spmi.write_u32(60, u32::from(self.uid));
        spmi.update_checksum();
        let mut bytes = Vec::new();
        spmi.to_aml_bytes(&mut bytes);
        bytes
    }
}
