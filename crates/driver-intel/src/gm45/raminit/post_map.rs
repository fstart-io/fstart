//! Cold DDR3 post-map programming from coreboot gm45/raminit.c, thermal.c and igd.c.
//! This does not attest DRAM integrity or initialize a display pipeline/VBT.

use super::super::regs::{
    CapidHigh, Channel, Deven, Drc1, FsbClock, FsbThermalCtrl, Ggc, Gm49Ctrl, GmchVariant, IgdGate,
    IgdIndex, MchBar, PegGate, ThermCtrl0, ThermalCfg, ThermalCtrl, vco_table_index,
};
use super::*;
use crate::generic::spd::ChipWidth;
use crate::gm45::Gm45GraphicsPolicy;
use crate::gmch::poll::wait_clear;
use tock_registers::interfaces::{ReadWriteable, Readable, Writeable};
use tock_registers::{register_bitfields, register_structs};

register_bitfields![u16,
    /// IGD display clock (PCI 00:02.0 offset 0xcc, 16-bit).
    DisplayClock [
        FREQUENCY OFFSET(0) NUMBITS(10) []
    ],
    /// Graphics clock frequency and gating (PCI 00:02.0 offset 0xf0, 16-bit).
    pub(super) Gcfgc [
        RENDER OFFSET(0) NUMBITS(4) [],
        UPDATE OFFSET(5) NUMBITS(1) [],
        SAMPLER OFFSET(8) NUMBITS(4) [],
        DISPLAY OFFSET(12) NUMBITS(1) []
    ],
    /// PEG link control (PCI 00:01.0 offset 0x224, 16-bit).
    PegLinkControl [
        BIT8 OFFSET(8) NUMBITS(1) []
    ],
    /// PCI 00:01.0 offset 0xa08, 16-bit.
    PegA08 [
        BIT15 OFFSET(15) NUMBITS(1) []
    ],
    /// PCI 00:01.0 offset 0xa84, 16-bit.
    PegA84 [
        BIT8 OFFSET(8) NUMBITS(1) []
    ],
    /// PCI 00:01.0 offset 0xb00, 16-bit.
    PegB00 [
        F3 OFFSET(3) NUMBITS(3) [],
        F8 OFFSET(8) NUMBITS(2) []
    ]
];

register_bitfields![u32,
    /// PCI 00:01.0 offset 0x200, 32-bit.
    PegControl [
        BIT18 OFFSET(18) NUMBITS(1) []
    ],
    /// PEG link status (PCI 00:01.0 offset 0x214, 32-bit).
    PegStatus [
        BUSY OFFSET(16) NUMBITS(4) []
    ],
    /// PCI 00:01.0 offset 0xb14, 32-bit.
    PegB14 [
        BIT17 OFFSET(17) NUMBITS(1) []
    ]
];

register_structs! {
    pub(super) IgdPciRegs {
        (0x000 => pub(super) vendor: MmioReadWrite<u16>),
        (0x002 => _pad0: [u8; 0xca]),
        (0x0cc => display_clock: MmioReadWrite<u16, DisplayClock::Register>),
        (0x0ce => _pad1: [u8; 0x22]),
        (0x0f0 => pub(super) gcfgc: MmioReadWrite<u16, Gcfgc::Register>),
        (0x0f2 => @END),
    }
}

register_structs! {
    PegPciRegs {
        (0x000 => _pad0: [u8; 0x200]),
        (0x200 => control: MmioReadWrite<u32, PegControl::Register>),
        (0x204 => _pad1: [u8; 0x10]),
        (0x214 => status: MmioReadWrite<u32, PegStatus::Register>),
        (0x218 => _pad2: [u8; 0xc]),
        (0x224 => link_control: MmioReadWrite<u16, PegLinkControl::Register>),
        (0x226 => _pad3: [u8; 0x7e2]),
        (0xa08 => reg_a08: MmioReadWrite<u16, PegA08::Register>),
        (0xa0a => _pad4: [u8; 0x7a]),
        (0xa84 => reg_a84: MmioReadWrite<u16, PegA84::Register>),
        (0xa86 => _pad5: [u8; 0x7a]),
        (0xb00 => reg_b00: MmioReadWrite<u16, PegB00::Register>),
        (0xb02 => _pad6: [u8; 0x12]),
        (0xb14 => reg_b14: MmioReadWrite<u32, PegB14::Register>),
        (0xb18 => @END),
    }
}

/// Validated post-map graphics plan computed during preflight.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum GraphicsPlan {
    Discrete {
        variant: GmchVariant,
        igd_fused_off: bool,
    },
    Enabled {
        variant: GmchVariant,
        display_clock: u16,
        policy: Gm45GraphicsPolicy,
    },
}

impl GraphicsPlan {
    const fn variant(self) -> GmchVariant {
        match self {
            Self::Discrete { variant, .. } | Self::Enabled { variant, .. } => variant,
        }
    }
}

fn validate_variant(
    capid_high: u32,
    graphics: Gm45GraphicsPolicy,
) -> Result<GmchVariant, ServiceError> {
    let variant = GmchVariant::from_capid_high(capid_high)?;
    let capid = tock_registers::LocalRegisterCopy::<u32, CapidHigh::Register>::new(capid_high);
    if graphics != Gm45GraphicsPolicy::Discrete
        && (capid.is_set(CapidHigh::IGD_DISABLED) || variant == GmchVariant::Pm45)
    {
        return Err(ServiceError::HardwareError);
    }
    Ok(variant)
}

// thermal.c: four words per populated channel, indexed by width, density and speed.
fn thermal_words(clock: MemClock, width: ChipWidth, density: u8) -> Option<[u32; 4]> {
    let words = match (clock, width, density) {
        (MemClock::Mhz533, ChipWidth::X16, _) => [0x0d0b0403, 0x060d, 0x2d0b221a, 0xc779956e],
        (MemClock::Mhz533, ChipWidth::X8, d) => [
            0x06040101,
            0x0506,
            if d == 3 { 0xa1071416 } else { 0x1a071416 },
            0x7246643f,
        ],
        (MemClock::Mhz400, ChipWidth::X16, _) => [0x06030100, 0x0506, 0x3e081714, 0xbb79a171],
        (MemClock::Mhz400, ChipWidth::X8, 0 | 1) => [0x05050101, 0x0503, 0x1e08170d, 0x502f3827],
        (MemClock::Mhz400, ChipWidth::X8, 2) => [0x05060101, 0x0503, 0x3306130e, 0x5763485d],
        (MemClock::Mhz400, ChipWidth::X8, 3) => [0x05060101, 0x0503, 0x57051010, 0x5fd15dde],
        (MemClock::Mhz333, ChipWidth::X16, _) => [0x02000000, 0x0402, 0x46061111, 0xb579a772],
        (MemClock::Mhz333, ChipWidth::X8, 0 | 1) => [0x04070101, 0x0501, 0x20081808, 0x3f23221b],
        (MemClock::Mhz333, ChipWidth::X8, 2) => [0x04070101, 0x0501, 0x3f05120a, 0x49713a6c],
        (MemClock::Mhz333, ChipWidth::X8, 3) => [0x04070101, 0x0501, 0x32040e0d, 0x55ff59ff],
        _ => return None,
    };
    (density <= 3).then_some(words)
}

const fn gate_weight(clock: MemClock, interleaved: bool) -> u32 {
    match (clock, interleaved) {
        (MemClock::Mhz533, true) => 0xc8f81717,
        (MemClock::Mhz400, true) => 0x96ba1717,
        (MemClock::Mhz333, true) => 0x7d9b1717,
        (MemClock::Mhz533, false) => 0x53661717,
        (MemClock::Mhz400, false) => 0x886e1717,
        (MemClock::Mhz333, false) => 0x38621717,
    }
}

fn thermal(
    mch: MchBar,
    dimms: &Ddr3Channels,
    timing: &Ddr3Timing,
    interleaved: bool,
    fsb: FsbClock,
    variant: GmchVariant,
) {
    for ch in Channel::ALL {
        let Some(dimm) = dimms.dimms[ch.index()] else {
            continue;
        };
        let words = thermal_words(timing.clock, dimm.width, dimm.density_code)
            .expect("validated before programming");
        for (index, &value) in words.iter().enumerate() {
            mch.reg(MchBar::thermal_word(ch, index)).set(value);
        }
        mch.reg(MchBar::gate_weight(ch))
            .set(gate_weight(timing.clock, interleaved));
    }
    for ch in Channel::ALL {
        mch.reg(MchBar::thermal_aux(ch)).set(0x0000_4020);
    }
    for ch in Channel::ALL {
        mch.reg(MchBar::thermal_ctrl(ch)).set(0x0030_4848);
    }
    for ch in Channel::ALL {
        mch.reg(MchBar::thermal_cfg0(ch))
            .modify(ThermalCfg::F16.val(0xa481) + ThermalCfg::F0.val(7));
    }
    for ch in Channel::ALL {
        mch.reg(MchBar::thermal_cfg1(ch))
            .modify(ThermalCfg::F16.val(0xa281) + ThermalCfg::F0.val(7));
    }

    mch.reg(MchBar::THERM_1070).set(1);
    mch.reg(MchBar::THERM_1080).set(6);
    let pm45 = variant == GmchVariant::Pm45;
    for (sensor, active) in [(0, !pm45), (1, pm45)] {
        mch.reg(MchBar::therm_cfg1(sensor)).set(0);
        mch.reg(MchBar::therm_cfg2(sensor))
            .set(if active { 0x92 } else { 0 });
        mch.reg(MchBar::therm_cfg7(sensor)).set(0);
        mch.reg(MchBar::therm_ctrl0(sensor))
            .set(if active { 0x2309 } else { 0 });
        mch.reg(MchBar::therm_ctrl1(sensor)).set(0);
        mch.reg(MchBar::therm_misc(sensor)).set(0x98);
    }
    for sensor in 0..2 {
        mch.reg(MchBar::therm_ctrl0(sensor))
            .modify(ThermCtrl0::BIT31::SET);
    }
    for ch in Channel::ALL {
        mch.reg(MchBar::thermal_ctrl(ch))
            .modify(ThermalCtrl::BIT31::SET);
    }
    match variant {
        GmchVariant::Gm49 => {
            mch.reg(MchBar::THERMAL_CTRL).set(0x2000_383a);
            mch.reg(MchBar::GM49_CTRL).modify(Gm49Ctrl::BIT15::CLEAR);
        }
        GmchVariant::Pm45 => {}
        _ => {
            mch.reg(MchBar::THERMAL_CTRL).set(0xa000_383a);
        }
    }
    mch.reg(MchBar::FSB_THERMAL).set(match fsb {
        FsbClock::Mhz667 => 0x0fd8_8000,
        FsbClock::Mhz800 => 0x1303_c000,
        FsbClock::Mhz1067 => 0x194a_0000,
    });
    mch.reg(MchBar::FSB_THERMAL_CTRL)
        .modify(FsbThermalCtrl::F0.val(4));
}

fn planned_display_clock(vco: u8, variant: GmchVariant) -> Result<u16, ServiceError> {
    let (_, _, select) = super::igd_frequency_codes(vco, variant)?;
    display_clock(vco, select << 12)
}

fn display_clock(vco: u8, f0: u16) -> Result<u16, ServiceError> {
    let index = vco_table_index(vco)?;
    Ok([[222, 228, 222, 222], [333, 320, 333, 333]][usize::from(f0 & (1 << 12) != 0)][index])
}

fn init_igd(
    mch: MchBar,
    hb: &super::super::Gm45HostBridgePciConfig,
    plan: GraphicsPlan,
) -> Result<(), ServiceError> {
    let (variant, clock, graphics) = match plan {
        GraphicsPlan::Discrete { igd_fused_off, .. } => {
            hb.ggc.modify(Ggc::GMS.val(0) + Ggc::IVD::SET);
            mch.reg(MchBar::IGD_GATE).modify(IgdGate::BIT0::SET);
            if !igd_fused_off {
                mch.reg(MchBar::GM49_CTRL).modify(Gm49Ctrl::BIT14::SET);
                mch.reg(MchBar::IGD_INDEX)
                    .modify(IgdIndex::F13.val(4) + IgdIndex::BIT12::SET);
            }
            hb.deven
                .modify(Deven::IGD::CLEAR + Deven::IGD_SECONDARY::CLEAR);
            return Ok(());
        }
        GraphicsPlan::Enabled {
            variant,
            display_clock,
            policy,
        } => (variant, display_clock, policy),
    };
    // SAFETY: ECAM was installed before DRAM init; offsets fit a function's 4 KiB window.
    let igd = unsafe { EcamDevice::new(0, 2, 0).regs::<IgdPciRegs>() };
    mch.reg(MchBar::HSYNC).set(0x5a);
    mch.reg(MchBar::VSYNC).set(0x5a);
    igd.display_clock.modify(DisplayClock::FREQUENCY.val(clock));
    // map::program already installed the computed GGC before this step.
    // GL40/GS40/GL43 do not have the PEG link registers below.
    if !variant.has_peg() {
        return Ok(());
    }
    let peg = unsafe { EcamDevice::new(0, 1, 0).regs::<PegPciRegs>() };
    let deven = hb.deven.extract();
    if !deven.is_set(Deven::PEG) {
        hb.deven.set(deven.get() | Deven::PEG::SET.value);
    }
    peg.reg_a08.modify(PegA08::BIT15::CLEAR);
    peg.reg_a84.modify(PegA84::BIT8::SET);
    peg.reg_b00.modify(PegB00::F8.val(3) + PegB00::F3.val(7));
    peg.reg_b14.modify(PegB14::BIT17::CLEAR);
    // Coreboot also restores a PEG function that was initially hidden when
    // hybrid graphics is selected; the temporary DEVEN enable is not policy.
    if !deven.is_set(Deven::PEG) || graphics == Gm45GraphicsPolicy::Integrated {
        let peg_gate = mch.reg(MchBar::PEG_GATE);
        peg_gate.modify(PegGate::BIT5::SET + PegGate::BIT0::SET);
        peg.control.modify(PegControl::BIT18::SET);
        peg.link_control.modify(PegLinkControl::BIT8::SET);
        peg.control.modify(PegControl::BIT18::CLEAR);
        // Coreboot polls 0x214[19:16] until PEG is idle. Bound the wait to fail closed.
        wait_clear(&peg.status, PegStatus::BUSY, 100_000)?;
        hb.deven.set(deven.get() & !Deven::PEG::SET.value);
        peg_gate.modify(PegGate::BIT5::CLEAR + PegGate::BIT0::CLEAR);
    }
    Ok(())
}

pub(super) fn preflight(
    mch: MchBar,
    dimms: &Ddr3Channels,
    timing: &Ddr3Timing,
    graphics: Gm45GraphicsPolicy,
    capid_high: u32,
) -> Result<GraphicsPlan, ServiceError> {
    let variant = validate_variant(capid_high, graphics)?;
    for dimm in dimms.dimms.iter().flatten() {
        thermal_words(timing.clock, dimm.width, dimm.density_code)
            .ok_or(ServiceError::HardwareError)?;
    }
    if graphics == Gm45GraphicsPolicy::Discrete {
        let capid = tock_registers::LocalRegisterCopy::<u32, CapidHigh::Register>::new(capid_high);
        return Ok(GraphicsPlan::Discrete {
            variant,
            igd_fused_off: capid.is_set(CapidHigh::IGD_DISABLED),
        });
    }
    // SAFETY: ECAM was installed before DRAM init.
    let igd = unsafe { EcamDevice::new(0, 2, 0).regs::<IgdPciRegs>() };
    if igd.vendor.get() != 0x8086 {
        return Err(ServiceError::HardwareError);
    }
    // Preflight precedes GCFGC programming. Derive the clock from the
    // selector we will write, never its reset/previous-boot value.
    let display_clock = planned_display_clock(mch.reg(MchBar::HPLL_VCO).get(), variant)?;
    Ok(GraphicsPlan::Enabled {
        variant,
        display_clock,
        policy: graphics,
    })
}

pub(super) fn program(
    inputs: &RaminitInputs<'_>,
    hb: &super::super::Gm45HostBridgePciConfig,
    interleaved: bool,
    graphics_plan: GraphicsPlan,
) -> Result<(), ServiceError> {
    for ch in Channel::ALL {
        if let Some(dimm) = inputs.dimms.dimms[ch.index()] {
            inputs
                .mch
                .reg(MchBar::drc1(ch))
                .modify(Drc1::POST_MAP_MODE.val(if dimm.ranks == 1 { 0xb1 } else { 0x91 }));
        }
    }
    // coreboot raminit.c: clear ICH9 LPC GEN_PMCON_2 bit 7 only after final map/optimizations.
    EcamDevice::new(0, 0x1f, 0).and8(0xa2, !(1 << 7));
    thermal(
        inputs.mch,
        inputs.dimms,
        inputs.timing,
        interleaved,
        inputs.fsb,
        graphics_plan.variant(),
    );
    init_igd(inputs.mch, hb, graphics_plan)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn gm45_thermal_tables_and_modes() {
        assert_eq!(
            thermal_words(MemClock::Mhz533, ChipWidth::X8, 3),
            Some([0x06040101, 0x0506, 0xa1071416, 0x7246643f])
        );
        assert_eq!(
            thermal_words(MemClock::Mhz400, ChipWidth::X8, 0),
            Some([0x05050101, 0x0503, 0x1e08170d, 0x502f3827])
        );
        assert_eq!(
            thermal_words(MemClock::Mhz333, ChipWidth::X16, 2),
            Some([0x02000000, 0x0402, 0x46061111, 0xb579a772])
        );
        assert_eq!(
            thermal_words(MemClock::Mhz333, ChipWidth::X8, 3),
            Some([0x04070101, 0x0501, 0x32040e0d, 0x55ff59ff])
        );
        assert_eq!(thermal_words(MemClock::Mhz400, ChipWidth::X8, 4), None);
        assert_eq!(gate_weight(MemClock::Mhz533, true), 0xc8f81717);
        assert_eq!(gate_weight(MemClock::Mhz533, false), 0x53661717);
        assert_eq!(gate_weight(MemClock::Mhz400, true), 0x96ba1717);
        assert_eq!(gate_weight(MemClock::Mhz333, false), 0x38621717);
    }
    #[test]
    fn gm45_igd_fuse_policy_and_display_clocks() {
        assert_eq!(
            validate_variant(7 << 10 | 1 << 1, Gm45GraphicsPolicy::Discrete),
            Ok(GmchVariant::Pm45)
        );
        assert!(validate_variant(7 << 10, Gm45GraphicsPolicy::Integrated).is_err());
        assert!(validate_variant(1 << 10 | 1 << 3 | 1 << 1, Gm45GraphicsPolicy::Hybrid).is_err());
        assert!(validate_variant(4 << 10 | 1 << 3, Gm45GraphicsPolicy::Discrete).is_err());
        assert_eq!(display_clock(4, 0), Ok(222));
        assert_eq!(display_clock(0, 1 << 12), Ok(320));
        assert_eq!(display_clock(1, 0), Ok(222));
        assert_eq!(display_clock(2, 1 << 12), Ok(333));
        assert!(display_clock(7, 0).is_err());
        for (vco, clock) in [(0, 320), (1, 333), (2, 333), (4, 333)] {
            assert_eq!(planned_display_clock(vco, GmchVariant::Gm47), Ok(clock));
            assert_ne!(
                planned_display_clock(vco, GmchVariant::Gm47),
                display_clock(vco, 0)
            );
        }
    }
}
