//! Desktop V11 tables. MTS: SmuV11Dxe 871349b8-c7e6-443a-b9ed-91a41afffc82,
//! builder 0x1f64. VMR: SmuV11DxeVMR 9a29bbe9-74bb-41d3-bcae-6b086e0fe0c5,
//! builder 0x3934 and APIC map 0x28ce. The VMR map begins four bytes before
//! Milan's; the layouts are not interchangeable despite their equal sizes.

use zerocopy::little_endian::{I32, U16, U32};
use zerocopy::{FromBytes, FromZeros, Immutable, IntoBytes, KnownLayout, Unaligned};

use super::pptable::{Limits, PlatformLimits, Tuning, cppc_map};

#[derive(
    Debug,
    Clone,
    Copy,
    Default,
    PartialEq,
    Eq,
    FromBytes,
    IntoBytes,
    Immutable,
    KnownLayout,
    Unaligned,
)]
#[repr(C)]
pub struct FanCurve {
    pub override_enabled: u8,
    pub hysteresis: u8,
    pub low_temp: u8,
    pub medium_temp: u8,
    pub high_temp: u8,
    pub critical_temp: u8,
    pub low_pwm: u8,
    pub medium_pwm: u8,
    pub high_pwm: u8,
    pub pwm_frequency: u8,
    pub polarity: u8,
}

/// The fan policy selected by the full live reply to SMU message 0x23.
#[derive(Debug, Clone, Copy)]
pub struct FanSku {
    pub power_and_thermal_limit: u32,
    pub curve: FanCurve,
}

#[derive(Debug, Clone, Copy, Default, FromBytes, IntoBytes, Immutable, KnownLayout, Unaligned)]
#[repr(C)]
pub struct Telemetry {
    pub cpu_full_scale_current: U32,
    pub cpu_offset: I32,
    pub soc_full_scale_current: U32,
    pub soc_offset: I32,
}

/// Layout shared by the desktop BIOS interfaces through byte 0x63.
#[derive(Debug, Clone, Copy, Default, FromBytes, IntoBytes, Immutable, KnownLayout, Unaligned)]
#[repr(C)]
pub struct Common {
    pub limits: Limits,
    pub platform: PlatformLimits,
    pub fan: FanCurve,
    /// PCD 0x394 on MTS, not overwritten by the SKU's fan curve.
    pub temp_curve_filter_enable: u8,
    pub tuning: Tuning,
    pub pcie_esm: [u8; 4],
    pub df_cstate: [u8; 8],
    pub xgmi_width: [u8; 4],
    pub telemetry: Telemetry,
}

impl Common {
    /// Override the base fan curve only on a matching live SKU reply.
    /// A zero reply means no override. Apply any explicit CBS override
    /// after this package fixup, as the donor DXEs do.
    pub fn select_fan(&mut self, answer: u32, skus: &[FanSku]) {
        if answer != 0
            && let Some(sku) = skus
                .iter()
                .find(|sku| sku.power_and_thermal_limit == answer)
        {
            self.fan = sku.curve;
        }
    }
}

#[derive(Debug, Clone, Copy, FromBytes, IntoBytes, Immutable, KnownLayout, Unaligned)]
#[repr(C)]
pub struct MtsPpTable {
    pub common: Common,
    pub oc_disable: u8,
    pub oc_min_vid: u8,
    pub oc_max_freq: U16,
    _reserved_68: [u8; 2],
    pub fmax_override: U16,
    pub apbdis_df_pstate: u8,
    _reserved_6d: [u8; 7],
    pub cppc_thread_count: U16,
    pub wait_vid_comp_disable: u8,
    pub voltage_slew_rate: u8,
    pub cppc_apic_ids: [U16; 256],
    _reserved_278: [u8; 4],
}

#[derive(Debug, Clone, Copy, FromBytes, IntoBytes, Immutable, KnownLayout, Unaligned)]
#[repr(C)]
pub struct VmrPpTable {
    pub common: Common,
    pub oc_disable: u8,
    pub oc_min_vid: u8,
    pub oc_max_freq: U16,
    pub cclk_freq: U16,
    pub fmax_override: U16,
    pub apbdis_df_pstate: u8,
    _df_pstate_override_disabled: [u8; 2],
    pub slt_bios: u8,
    pub htf_max_temperature: U16,
    pub htf_max_frequency: U16,
    pub mtf_max_temperature: U16,
    pub mtf_max_frequency: U16,
    _reserved_78: [u8; 4],
    pub cppc_thread_count: U16,
    _reserved_7e: [u8; 2],
    pub cppc_apic_ids: [U16; 256],
    _reserved_280: [u8; 0xd],
    /// VMR builder 0x3bb6, PCD 0x18e; meaning not named by the DXE.
    pub pcd_18e: u8,
    /// VMR builder 0x3c03, PCD 0x4a4 unless 0xff (leave zero).
    pub pcd_4a4: u8,
    /// VMR builder 0x3c16, PCD 0x594; meaning not named by the DXE.
    pub pcd_594: u8,
    pub lclk_max_frequency: U16,
    pub lclk_min_frequency: U16,
    _reserved_294: [u8; 0x70],
}

impl MtsPpTable {
    /// `ids` are the initial APIC IDs of the enabled threads in launch order.
    pub fn new(common: Common, ids: &[u16]) -> Self {
        let mut table = Self::new_zeroed();
        table.common = common;
        (table.cppc_thread_count, table.cppc_apic_ids) = cppc_map(ids);
        table
    }
}

impl VmrPpTable {
    pub fn new(common: Common, ids: &[u16]) -> Self {
        let mut table = Self::new_zeroed();
        table.common = common;
        // SmuV11DxeVMR 0x3aee disables both DF P-state override fields.
        table._df_pstate_override_disabled = [1, 1];
        (table.cppc_thread_count, table.cppc_apic_ids) = cppc_map(ids);
        table
    }
}
