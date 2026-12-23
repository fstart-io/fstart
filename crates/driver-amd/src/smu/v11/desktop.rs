//! Desktop V11 boot sequence, separate from the SP3 DXE workarounds.
//! SmuV11Dxe 871349b8-c7e6-443a-b9ed-91a41afffc82 and SmuV11DxeVMR
//! 9a29bbe9-74bb-41d3-bcae-6b086e0fe0c5.

pub mod lane_map;

use core::num::NonZeroU32;
use tock_registers::{LocalRegisterCopy, interfaces::Readable, register_bitfields};

use crate::smn::{SmnAccess, SmnReg};

use super::desktop_pptable::{MtsPpTable, VmrPpTable};
use super::{SmuError, SmuMessages, enable_features, features, msg, send1};

/// The two desktop SMU V11 firmware interfaces.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Interface {
    Mts,
    Vmr,
}

/// FchHuashanPei 0x09dc8879: enable the SATA activity LED wake before
/// the SATA controller loop (V11 0x31, EnableSataActLWka in SmuDefs.h).
pub fn enable_sata_activity_led<M: SmuMessages + ?Sized>(smu: &M) -> Result<(), SmuError> {
    send1(smu, 0x31, 0).map(drop)
}

/// The live SMU reply. DXE uses the first query to pick the SKU fan
/// override, and repeats it after transferring the table and log address.
pub fn power_and_thermal_limit<M: SmuMessages + ?Sized>(smu: &M) -> Result<u32, SmuError> {
    send1(smu, 0x23, 0)
}

/// Physical addresses of the reserved, populated buffers the SMU reads.
#[derive(Debug, Clone, Copy)]
pub enum PowerTableDma {
    Mts {
        table: u64,
        /// The 0x80-byte buffer transferred by message 0x11 on MTS only.
        lane_map: u64,
    },
    Vmr {
        table: u64,
    },
}

/// Resolved optional DXE policy. The PCD-numbered MTS fields are not
/// given names in the vendor callback. The cold desktop defaults leave
/// all of these fields unset (SmuV11Dxe 0xca8, SmuV11DxeVMR 0xc0e).
#[derive(Debug, Clone, Copy, Default)]
pub struct PowerDxePolicy {
    /// Address and byte size for the additional debug buffer (message 7).
    pub debug_dram: Option<(u64, NonZeroU32)>,
    /// MTS PCD 0x432: send its nonzero value in message 0x30.
    pub mts_pcd_432: Option<NonZeroU32>,
    /// MTS PCD 0x275: send message 0x33 with zero when enabled.
    pub mts_pcd_275: bool,
    /// MTS PCD 0x166: send its nonzero value in message 0x36.
    pub mts_pcd_166: Option<NonZeroU32>,
    /// VMR PCD 0x59b: enable SMU POST codes (message 0x42).
    pub vmr_post_codes: Option<NonZeroU32>,
    /// VMR PCD 0x4d7: optional SMU DXE SPI parameters (message 0x47,
    /// distinct from Huashan's later 0x46 callback).
    pub vmr_spi_4byte: Option<NonZeroU32>,
}

/// The cold desktop power sequence with the optional DXE policy off.
pub fn publish_power<M: SmuMessages + ?Sized>(
    smu: &M,
    dma: PowerTableDma,
    tools: u64,
) -> Result<u32, SmuError> {
    publish_power_with(smu, dma, tools, &PowerDxePolicy::default())
}

/// SMU DXE before AP launch: PPTable, MTS lane map, AGM log (four pages by
/// default), optional debug controls and the second limits query. The
/// caller owns the buffers and ensures they are resident and DMA-visible.
pub fn publish_power_with<M: SmuMessages + ?Sized>(
    smu: &M,
    dma: PowerTableDma,
    tools: u64,
    policy: &PowerDxePolicy,
) -> Result<u32, SmuError> {
    match dma {
        PowerTableDma::Mts { table, lane_map } => {
            super::transfer_pptable(smu, table, size_of::<MtsPpTable>() as u32)?;
            super::transfer_lane_map(smu, lane_map)?;
        }
        PowerTableDma::Vmr { table } => {
            super::transfer_pptable(smu, table, size_of::<VmrPpTable>() as u32)?;
        }
    }
    super::set_tools_dram(smu, tools)?;
    let mts = matches!(dma, PowerTableDma::Mts { .. });
    if mts {
        if let Some(arg) = policy.mts_pcd_432 {
            send1(smu, 0x30, arg.get())?;
        }
        if policy.mts_pcd_275 {
            send1(smu, 0x33, 0)?;
        }
        if let Some(arg) = policy.mts_pcd_166 {
            send1(smu, 0x36, arg.get())?;
        }
    }
    if let Some((address, size)) = policy.debug_dram {
        super::set_debug_dram(smu, address, size.get())?;
    }
    let answer = power_and_thermal_limit(smu)?;
    if !mts {
        if let Some(arg) = policy.vmr_post_codes {
            send1(smu, 0x42, arg.get())?;
        }
        if let Some(arg) = policy.vmr_spi_4byte {
            send1(smu, 0x47, arg.get())?;
        }
    }
    Ok(answer)
}

register_bitfields![u32,
    /// SMN 0x0005_d3c0 (32-bit), VMR package fuse.
    VmrPolicyFuse [
        /// The DXE may submit PCD 0x549 to message 0x52.
        POLICY_52_VALID OFFSET(16) NUMBITS(1) []
    ]
];

/// VMR package fixup after the first 0x23 query, before table transfer
/// (SmuV11DxeVMR 0x1aa8–0x1b12). A 0xff policy is the donor's auto value,
/// and the fuse bit must be set on the live die even with an explicit value.
pub fn vmr_package_override<M: SmuMessages + ?Sized>(
    smu: &M,
    smn: &impl SmnAccess,
    pcd_549: u8,
) -> Result<(), SmuError> {
    if pcd_549 == 0xff {
        return Ok(());
    }
    let fuse = smn
        .reg(SmnReg::<VmrPolicyFuse::Register>::new(0x0005_d3c0))
        .get();
    if fuse == u32::MAX {
        return Err(SmuError::Unavailable);
    }
    if LocalRegisterCopy::new(fuse).is_set(VmrPolicyFuse::POLICY_52_VALID) {
        send1(smu, 0x52, pcd_549.into())?;
    }
    Ok(())
}

/// AM4 package feature defaults before CBS overrides (0x1907 on MTS;
/// 0x1807 on VMR). CC6 is sequenced by the CCX-done callback.
impl Interface {
    pub const fn feature_mask(self) -> u32 {
        match self {
            Self::Mts => 0x017e_27ff,
            Self::Vmr => 0x017e_e7ff,
        }
    }
}

/// Resolved board/CBS policy for the CCX-done callback.
#[derive(Debug, Clone, Copy)]
pub struct CcxDonePolicy {
    pub feature_mask: u32,
    /// DC BTC's two PCD bytes (low, high). If both calibrations are off,
    /// feature enable is a single command and includes CC6.
    pub dc_btc: Option<[u8; 2]>,
    /// Vermeer only, PCD 0x501. Its message ID is not a reset command.
    pub fll_btc: bool,
    /// Vermeer PCD 0x227/0x86: apply the VddOff VID override after CC6.
    pub vdd_off_vid: Option<u32>,
}

/// SMU DXE CCX-done callback, after every enabled AP checked in. AM4 does
/// not take Rome's SP3 delay or the Milan-only SoC BTC/APML path.
pub fn ccx_done<M: SmuMessages + ?Sized>(
    smu: &M,
    interface: Interface,
    policy: &CcxDonePolicy,
) -> Result<(), SmuError> {
    let vmr = interface == Interface::Vmr;
    let fll_btc = vmr && policy.fll_btc;
    if fll_btc || policy.dc_btc.is_some() {
        enable_features(smu, policy.feature_mask & !features::CC6, 0)?;
        if let Some(dc_btc) = policy.dc_btc {
            send1(smu, msg::DC_BTC, u16::from_le_bytes(dc_btc).into())?;
        }
        if fll_btc {
            send1(smu, 0x37, 0)?;
        }
        enable_features(smu, policy.feature_mask & features::CC6, 0)?;
    } else {
        enable_features(smu, policy.feature_mask, 0)?;
    }
    if vmr && let Some(arg) = policy.vdd_off_vid {
        send1(smu, 0x43, if arg < 0x60e { arg } else { 0 })?;
    }
    Ok(())
}

/// A DXE LCLK DPM policy entry. The 12 selector bits are the high bits
/// of the instance dword in PCD 0x444; the low 16-bit value is its policy.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LclkOverride {
    Target { selector: u16, value: u16 },
    All { value: u16 },
}

/// The optional AM4 tail of CCX-done (MTS 0x1743–0x17f4, VMR
/// 0x1635–0x16e9). The donor's 0xfffffffe terminator is the end of the
/// slice here, and its 0xffffffff selector is [`LclkOverride::All`].
pub fn configure_lclk<M: SmuMessages + ?Sized>(
    smu: &M,
    interface: Interface,
    pcd: Option<NonZeroU32>,
    overrides: &[LclkOverride],
) -> Result<(), SmuError> {
    if let Some(value) = pcd {
        send1(smu, 0x2f, value.get())?;
    }
    let target_id = match interface {
        Interface::Mts => 0x34,
        Interface::Vmr => 0x35,
    };
    for &entry in overrides {
        match entry {
            LclkOverride::Target { selector, value } => {
                send1(
                    smu,
                    target_id,
                    (u32::from(selector) & 0x0fff) << 20 | u32::from(value),
                )?;
            }
            LclkOverride::All { value } => {
                send1(smu, target_id + 1, value.into())?;
            }
        }
    }
    Ok(())
}

/// Read the OC capability dword. The first caller, MsiOcDxe 0x3104,
/// uses a zero selector and tests the returned bits, not the input. The
/// later Setup query uses 0xfefefefe. Native callers can use either phase
/// without implementing UEFI variables or copying its unchecked poll.
pub fn oc_capabilities<M: SmuMessages + ?Sized>(smu: &M, selector: u32) -> Result<u32, SmuError> {
    send1(smu, 0x2c, selector)
}

/// BIOSSMC GetSmuVersion, used by the late desktop consumer.
pub fn firmware_version<M: SmuMessages + ?Sized>(smu: &M) -> Result<u32, SmuError> {
    send1(smu, 2, 0)
}

#[cfg(test)]
mod tests;
