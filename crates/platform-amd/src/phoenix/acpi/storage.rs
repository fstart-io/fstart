// SPDX-License-Identifier: MIT OR Apache-2.0
//! Phoenix root-port power resources. The board supplies PERST# and the
//! wired port; MPIO supplies the physical wrapper and training hold bit.
extern crate alloc;
use crate::acpi::dsdt::{bridge_name, storage_d3_enable_dsd};
use alloc::{format, vec::Vec};
use fstart_acpi::{
    Aml, AmlError, acpi_dsl,
    aml::{Name, PackageBuilder, Path},
    aml_linker::{device_vec, scope_vec},
};
use fstart_driver_amd::{
    dxio::{
        phx::{Binding, PORTS_PER_WRAPPER, Port, WRAPPERS},
        ports::core_reg,
    },
    fch::{
        acpimmio::{self, GppClkCntrl},
        gpio::{Control, Pin},
    },
    nbio::pcie,
    smn::SMN_INDEX,
};

/// The physical port assigned by the MPIO map phase. The host ACPI
/// baseline uses the assignment recorded on the target.
#[derive(Clone, Copy)]
pub struct PhysicalPort {
    pub wrapper: u8,
    pub local: u8,
}
impl From<&Binding> for PhysicalPort {
    fn from(b: &Binding) -> Self {
        Self {
            wrapper: b.engine.wrapper,
            local: b.local,
        }
    }
}

/// An NVMe port can opt into storage D3 without switching PERST#.
pub fn nvme(port: Port, reset: Option<(Pin, PhysicalPort)>) -> Result<Vec<u8>, AmlError> {
    let mut nvme_body = Vec::new();
    Name::new("_ADR".into(), &0u32).to_aml_bytes(&mut nvme_body);
    nvme_body.extend(storage_d3_enable_dsd());
    let nvme = device_vec("NVME", &nvme_body)?;

    let mut body = match reset {
        None => Vec::new(),
        Some((pin, physical)) => power_resource(port, pin, physical)?,
    };
    body.extend(nvme);
    let name = bridge_name(port.device, port.function);
    let name = core::str::from_utf8(&name).map_err(|_| AmlError::InvalidPath)?;
    scope_vec(&format!("\\_SB_.PCI0.{name}"), &body)
}

fn power_resource(port: Port, pin: Pin, physical: PhysicalPort) -> Result<Vec<u8>, AmlError> {
    if usize::from(physical.wrapper) >= WRAPPERS.len()
        || physical.local >= PORTS_PER_WRAPPER
        || pin.0 >= 256
    {
        return Err(AmlError::InvalidOperand);
    }
    let clocks = [
        GppClkCntrl::CLK0,
        GppClkCntrl::CLK1,
        GppClkCntrl::CLK2,
        GppClkCntrl::CLK3,
        GppClkCntrl::CLK4,
        GppClkCntrl::CLK5,
        GppClkCntrl::CLK6,
    ];
    let clock = clocks
        .get(usize::from(port.clk_req))
        .ok_or(AmlError::InvalidOperand)?;
    let clock_mask = !clock.val(3).value;
    let gpio = acpimmio::BASE + u64::from(pin.control());
    let clock_control = acpimmio::BASE + u64::from(acpimmio::MISC_GPP_CLK_CNTRL.offset);
    let hold_reg = pcie::core_raw(physical.wrapper.into(), core_reg::SWRST_CTL6);
    let hold = 1u32 << physical.local;
    let release = !hold;
    let sense = Control::PIN::SET.value;
    let enable = Control::OUTPUT_ENABLE::SET.value;
    let high = enable | Control::OUTPUT::SET.value;
    let low = !Control::OUTPUT::SET.value;
    let smn_base = super::super::ECAM + u64::from(SMN_INDEX);
    let address = fstart_pci::PciAddress::new(0, 0, port.device, port.function);
    let config = super::super::ECAM + fstart_pci::ecam::function_offset(address) as u64;
    let mut body: Vec<u8> = acpi_dsl! {
        Name("_S0W", 4u8);
        OperationRegion("NVGP", SystemMemory, #{dword gpio}, 0x04u32);
        Field("NVGP", DWordAcc, NoLock, Preserve) {
            NVGC, 32,
        }
        OperationRegion("NVCL", SystemMemory, #{dword clock_control}, 0x04u32);
        Field("NVCL", DWordAcc, NoLock, Preserve) {
            GCLK, 32,
        }
        OperationRegion("NVSM", SystemMemory, #{dword smn_base}, 0x08u32);
        Field("NVSM", DWordAcc, Lock, Preserve) {
            NVSI, 32,
            NVSD, 32,
        }
        OperationRegion("NVPC", SystemMemory, #{dword config}, 0x90u32);
        Field("NVPC", ByteAcc, NoLock, Preserve) {
            Offset(0x68),
            LCTL, 16,
            Offset(0x6b),
            LSTS, 8,
            Offset(0x88),
            LCT2, 16,
        }
        PowerResource("P0NV", 0u8, 0u16) {
            Name("SLCT", 0u16);
            Name("SLC2", 0u16);
            Method("_STA", 0, NotSerialized) {
                If ((NVGC & #{dword sense}) != 0u32) {
                    Return(1u8);
                }
                Return(0u8);
            }
            Method("_ON", 0, Serialized) {
                If ((NVGC & #{dword sense}) == 0u32) {
                    If (SLCT != 0u16) {
                        LCT2 = SLC2;
                        LCTL = SLCT;
                    }
                    Local0 = GCLK;
                    GCLK = Local0 & #{dword clock_mask};
                    GCLK = Local0;
                    Sleep(50u8);
                    NVSI = #{dword hold_reg};
                    NVSD = NVSD & #{dword release};
                    NVGC = NVGC | #{dword high};
                    Local1 = 0u32;
                    While ((Local1 < 500u32) && ((LSTS & 0x28u8) != 0x20u8)) {
                        Sleep(1u8);
                        Local1 = Local1 + 1u32;
                    }
                    Sleep(100u8);
                }
            }
            Method("_OFF", 0, Serialized) {
                If ((NVGC & #{dword sense}) != 0u32) {
                    SLCT = LCTL;
                    SLC2 = LCT2;
                    NVGC = (NVGC & #{dword low}) | #{dword enable};
                    NVSI = #{dword hold_reg};
                    NVSD = NVSD | #{dword hold};
                }
            }
        }
    }
    .into();
    let mut pr = PackageBuilder::new();
    pr.add_element(&Path::new("P0NV"));
    Name::new("_PR0".into(), &pr).to_aml_bytes(&mut body);
    Name::new("_PR3".into(), &pr).to_aml_bytes(&mut body);
    Ok(body)
}
