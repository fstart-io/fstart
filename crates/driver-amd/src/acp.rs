// SPDX-License-Identifier: MIT OR Apache-2.0
//! The ACP (audio coprocessor) 3.x of Raven/Picasso: its native shutdown
//! before DXIO. Register names from
//! Linux's ACP 3.x driver.
use crate::smn::{Smn, SmnReg};
use embedded_hal::delay::DelayNs;
use fstart_pci::ConfigRegionAccess;
use tock_registers::{
    fields::FieldValue,
    interfaces::{ReadWriteable, Readable, Writeable},
    register_bitfields,
};

register_bitfields![u32,
    PgfsmControl [POWER_ON OFFSET(0) NUMBITS(1) []],
    PgfsmStatus [STATE OFFSET(0) NUMBITS(2) [On = 0]],
    SoftReset [
        AUDIO OFFSET(0) NUMBITS(1) [],
        AUDIO_DONE OFFSET(16) NUMBITS(1) []
    ],
    Control [CLK_EN OFFSET(0) NUMBITS(1) []],
    DynamicCgMasterControl [ENABLE OFFSET(0) NUMBITS(16) []],
    PgmemCtrl [SHUT_DOWN OFFSET(16) NUMBITS(12) []],
    MemPgStatus [SHUT_DOWN OFFSET(0) NUMBITS(12) []],
    /// NBIF strap of the ACP function.
    NbifStrap [ENABLE OFFSET(28) NUMBITS(1) []]
];
const SOFT_RESET: SmnReg<SoftReset::Register> = SmnReg::new(0x0124_1000);
const CONTROL: SmnReg<Control::Register> = SmnReg::new(0x0124_1004);
const DYNAMIC_CG_MASTER_CONTROL: SmnReg<DynamicCgMasterControl::Register> =
    SmnReg::new(0x0124_1010);
const PGFSM_CONTROL: SmnReg<PgfsmControl::Register> = SmnReg::new(0x0124_141c);
const PGFSM_STATUS: SmnReg<PgfsmStatus::Register> = SmnReg::new(0x0124_1420);
const PGMEM_CTRL: SmnReg<PgmemCtrl::Register> = SmnReg::new(0x0124_18c0);
const MEM_PG_STS: SmnReg<MemPgStatus::Register> = SmnReg::new(0x0124_18cc);
const NBIF_STRAP: SmnReg<NbifStrap::Register> = SmnReg::new(0x1013_4a00);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Error {
    pub register: u32,
    pub value: u32,
    pub mask: u32,
    pub expected: u32,
}
fn wait<R: tock_registers::RegisterLongName>(
    smn: &Smn<impl ConfigRegionAccess>,
    reg: SmnReg<R>,
    expected: FieldValue<u32, R>,
    delay: &mut impl DelayNs,
) -> Result<(), Error> {
    let (mask, expected) = (expected.mask(), expected.value);
    let mut value = 0;
    for _ in 0..1000 {
        value = smn.reg(reg).get();
        if value == u32::MAX {
            break;
        }
        if value & mask == expected {
            return Ok(());
        }
        delay.delay_us(1);
    }
    Err(Error {
        register: reg.address(),
        value,
        mask,
        expected,
    })
}
/// Disabled ACP must still be powered and taken out of reset to shut down
/// its SRAM. A timeout never proceeds to hide the unquiesced function.
pub fn power_off(
    smn: &Smn<impl ConfigRegionAccess>,
    enabled: bool,
    delay: &mut impl DelayNs,
) -> Result<(), Error> {
    if enabled {
        return Ok(());
    }
    smn.reg(PGFSM_CONTROL).modify(PgfsmControl::POWER_ON::SET);
    wait(smn, PGFSM_STATUS, PgfsmStatus::STATE::On, delay)?;
    smn.reg(CONTROL).modify(Control::CLK_EN::SET);
    smn.reg(SOFT_RESET).modify(SoftReset::AUDIO::SET);
    wait(smn, SOFT_RESET, SoftReset::AUDIO_DONE::SET, delay)?;
    smn.reg(SOFT_RESET).set(0);
    wait(
        smn,
        SOFT_RESET,
        SoftReset::AUDIO::CLEAR + SoftReset::AUDIO_DONE::CLEAR,
        delay,
    )?;
    smn.reg(DYNAMIC_CG_MASTER_CONTROL)
        .modify(DynamicCgMasterControl::ENABLE.val(0x1ff));
    smn.reg(PGMEM_CTRL).modify(PgmemCtrl::SHUT_DOWN.val(0xfff));
    wait(smn, MEM_PG_STS, MemPgStatus::SHUT_DOWN.val(0), delay)?;
    smn.reg(DYNAMIC_CG_MASTER_CONTROL).set(0);
    smn.reg(CONTROL).set(0);
    smn.reg(NBIF_STRAP).modify(NbifStrap::ENABLE::CLEAR);
    Ok(())
}

/// ACP 6.3 (Phoenix / Hawk Point) `ACP_PGFSM_CONTROL` (SMN `0x0124_1024`).
const PGFSM_CONTROL_V6_3: SmnReg<PgfsmControl::Register> = SmnReg::new(0x0124_1024);
/// ACP 6.3 `ACP_PGFSM_STATUS` (SMN `0x0124_1028`).
const PGFSM_STATUS_V6_3: SmnReg<PgfsmStatus::Register> = SmnReg::new(0x0124_1028);
/// ACP 6.3 `ACP_PIN_CONFIG` (SMN `0x0124_1440`).
const PIN_CONFIG_V6_3: SmnReg = SmnReg::new(0x0124_1440);
/// ACP 6.3 `ACP_PAD_DISABLE_OE_CTRL` (SMN `0x0124_1468`).
const PAD_DISABLE_OE_CTRL_V6_3: SmnReg = SmnReg::new(0x0124_1468);

/// ACP 6.3 audio pad mux selection (`ACP_PIN_CONFIG`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u32)]
pub enum PinConfig {
    /// HDA link + internal DMIC (openSIL Phoenix `ACP_PIN_CONFIG = 0x0a`).
    HdaDmic = 0x0a,
}

/// Power on ACP 6.3 if needed, select its audio pin mux (`ACP_PIN_CONFIG`),
/// and enable the audio pad outputs (`ACP_PAD_DISABLE_OE_CTRL = 0`).
pub fn configure_v6_3(
    smn: &Smn<impl ConfigRegionAccess>,
    pin_config: PinConfig,
    delay: &mut impl DelayNs,
) -> Result<(), Error> {
    if !smn
        .reg(PGFSM_STATUS_V6_3)
        .matches_all(PgfsmStatus::STATE::On)
    {
        smn.reg(PGFSM_CONTROL_V6_3)
            .modify(PgfsmControl::POWER_ON::SET);
        wait(smn, PGFSM_STATUS_V6_3, PgfsmStatus::STATE::On, delay)?;
    }
    smn.reg(PIN_CONFIG_V6_3).set(pin_config as u32);
    smn.reg(PAD_DISABLE_OE_CTRL_V6_3).set(0);
    Ok(())
}
