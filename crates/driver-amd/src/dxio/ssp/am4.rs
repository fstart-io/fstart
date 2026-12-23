//! The AM4 DXIO firmware setup order and family-specific variables.

use super::{EQ_SEARCH_PRESET, set_return_variables};
use crate::dxio::lanes::{PcieEngine, Speed};
use crate::dxio::{DxioError, DxioPolicy, Unit, prop, var};
use crate::smu::SmuMessages;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Die {
    Mts,
    Vmr,
}

// AmdNbioPciePei 0x09e46b36 and 0x09e4b773 identify the variable numbers and
// their PCD predicates, but not the firmware meaning of these three knobs.
const VMR_VARIABLE_1D: u32 = 0x1d;
const VMR_VARIABLE_1E: u32 = 0x1e;
const VARIABLE_1F: u32 = 0x1f;

/// AM4-only DXIO variables from AmdNbioPciePei 21be6180-733a-443b-df46-41c008047687.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Policy {
    /// Value of variable 1fh (MSI PCD 0x220); firmware meaning not known.
    pub variable_1f: u8,
    /// Enables variable 1dh on VMR (PCDs 0x400 == 1 and 0x3e6).
    pub vmr_variable_1d: bool,
    /// Enables variable 1eh on VMR (PCDs 0x400 == 1 and 0x66).
    pub vmr_variable_1e: bool,
}

impl Policy {
    pub const DEFAULT: Self = Self {
        variable_1f: 1,
        vmr_variable_1d: false,
        vmr_variable_1e: false,
    };
}

/// AM4 uses the preset search on links capable of Gen3. The chipset's
/// temporary Gen1 cap is applied after this calculation.
pub(in crate::dxio) fn eq_mode(pcie: &PcieEngine) -> Option<u8> {
    pcie.extra.eq_search_mode.or_else(|| {
        (!matches!(pcie.max_speed, Speed::Gen1 | Speed::Gen2)).then_some(EQ_SEARCH_PRESET)
    })
}

/// AmdNbioPciePei, MSI 0x09e4b703–0x09e4b9ea; the family-variable
/// helper is at 0x09e46b36. Unlike SP3, AM4 requests 13h before 00h.
pub(super) async fn setup<M: SmuMessages + ?Sized>(
    die: Die,
    unit: &mut Unit<'_, M>,
    policy: &DxioPolicy,
) -> Result<(), DxioError> {
    let d = &unit.dxio;
    let p = &policy.sp3;
    if policy.early_train_unit == Some((unit.socket, unit.die)) {
        d.reload_sm(u32::from(policy.reload_sm_arg)).await?;
    }
    unit.version = Some(d.version().await?);
    d.init().await?;
    if die == Die::Vmr {
        for (variable, enabled) in [
            (VMR_VARIABLE_1D, policy.am4.vmr_variable_1d),
            (VMR_VARIABLE_1E, policy.am4.vmr_variable_1e),
        ] {
            if enabled {
                d.set_var(variable, 1, 0).await?;
            }
        }
    }
    if p.ntb_hotplug {
        d.set_var(var::NTB_HP_EN, 1, 0).await?;
    }
    set_return_variables(d, p.map_exact_match).await?;
    d.set_var(VARIABLE_1F, u32::from(policy.am4.variable_1f), 0)
        .await?;
    d.set_var(var::PHY_PROG, u32::from(p.phy_prog), 0).await?;
    d.set_var(var::SKIP_PSP, u32::from(p.skip_psp), 0).await?;
    if let Some(s3) = p.s3_mode {
        d.set_var(var::S3_MODE, u32::from(s3), 0).await?;
    }
    d.load_caps().await?;
    unit.load_heaps().await?;
    if let Some([a, b, c]) = p.training_timers {
        d.set_prop(prop::TRAINING_TIMERS, a, b, c).await?;
    }
    for (code, value) in p.set_conf.iter().enumerate() {
        // Unlike optional sub-properties 3/4/5/7/8, 9 is always sent
        // with a boolean value (MSI PCD 0x10c).
        if let Some(value) = value.or((code == 9).then_some(0)) {
            d.set_prop(prop::SET_CONF, code as u32, value, 0).await?;
        }
    }
    d.set_var(var::PCIE_COMPL, u32::from(p.pcie_compliance), 0)
        .await?;
    d.sm_start().await
}
