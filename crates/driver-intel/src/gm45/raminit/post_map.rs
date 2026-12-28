//! Cold DDR3 post-map programming from coreboot gm45/raminit.c, thermal.c and igd.c.
//! This does not attest DRAM integrity or initialize a display pipeline/VBT.

use super::super::regs::{
    CapidHigh, Channel, Deven, Drc1, FsbClock, GmchVariant, MchBar, vco_table_index,
};
use super::*;
use crate::generic::spd::ChipWidth;
use crate::gm45::Gm45GraphicsPolicy;
use crate::gmch::poll::wait_clear;
use tock_registers::interfaces::{ReadWriteable, Readable, Writeable};
use tock_registers::{register_bitfields, register_structs};

register_bitfields![u32,
    /// PEG link status (PCI 00:01.0 offset 0x214, 32-bit).
    PegStatus [
        BUSY OFFSET(16) NUMBITS(4) []
    ]
];

register_structs! {
    IgdPciRegs {
        (0x000 => vendor: MmioReadWrite<u16>),
        (0x002 => _pad0: [u8; 0xca]),
        (0x0cc => display_clock: MmioReadWrite<u16>),
        (0x0ce => _pad1: [u8; 0x22]),
        (0x0f0 => clock_fuse: MmioReadWrite<u16>),
        (0x0f2 => @END),
    }
}

register_structs! {
    PegPciRegs {
        (0x000 => _pad0: [u8; 0x200]),
        (0x200 => control: MmioReadWrite<u32>),
        (0x204 => _pad1: [u8; 0x10]),
        (0x214 => status: MmioReadWrite<u32, PegStatus::Register>),
        (0x218 => _pad2: [u8; 0xc]),
        (0x224 => link_control: MmioReadWrite<u16>),
        (0x226 => _pad3: [u8; 0x7e2]),
        (0xa08 => igd_control: MmioReadWrite<u16>),
        (0xa0a => _pad4: [u8; 0x7a]),
        (0xa84 => igd_link: MmioReadWrite<u16>),
        (0xa86 => _pad5: [u8; 0x7a]),
        (0xb00 => igd_bridge: MmioReadWrite<u16>),
        (0xb02 => _pad6: [u8; 0x12]),
        (0xb14 => igd_misc: MmioReadWrite<u32>),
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
        let cfg0 = mch.reg(MchBar::thermal_cfg0(ch));
        cfg0.set((cfg0.get() & 0xfff8) | 0xa481_0007);
    }
    for ch in Channel::ALL {
        let cfg1 = mch.reg(MchBar::thermal_cfg1(ch));
        cfg1.set((cfg1.get() & 0xfff8) | 0xa281_0007);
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
        let ctrl0 = mch.reg(MchBar::therm_ctrl0(sensor));
        ctrl0.set(ctrl0.get() | (1 << 31));
    }
    for ch in Channel::ALL {
        let ctrl = mch.reg(MchBar::thermal_ctrl(ch));
        ctrl.set(ctrl.get() | (1 << 31));
    }
    match variant {
        GmchVariant::Gm49 => {
            mch.reg(MchBar::THERMAL_CTRL).set(0x2000_383a);
            let gm49 = mch.reg(MchBar::GM49_CTRL);
            gm49.set(gm49.get() & !(1 << 15));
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
    let fsb_ctrl = mch.reg(MchBar::FSB_THERMAL_CTRL);
    fsb_ctrl.set((fsb_ctrl.get() & !0x1f) | 4);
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
            hb.ggc.set((hb.ggc.get() & 0xff0f) | 2);
            let gate = mch.reg(MchBar::IGD_GATE);
            gate.set(gate.get() | 1);
            if !igd_fused_off {
                let gm49 = mch.reg(MchBar::GM49_CTRL);
                gm49.set(gm49.get() | (1 << 14));
                let idx = mch.reg(MchBar::IGD_INDEX);
                idx.set((idx.get() & !(7 << 13)) | (4 << 13) | (1 << 12));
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
    igd.display_clock
        .set((igd.display_clock.get() & 0xfc00) | clock);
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
    peg.igd_control.set(peg.igd_control.get() & !(1 << 15));
    peg.igd_link.set(peg.igd_link.get() | (1 << 8));
    peg.igd_bridge
        .set(peg.igd_bridge.get() | (3 << 8) | (7 << 3));
    peg.igd_misc.set(peg.igd_misc.get() & !(1 << 17));
    // Coreboot also restores a PEG function that was initially hidden when
    // hybrid graphics is selected; the temporary DEVEN enable is not policy.
    if !deven.is_set(Deven::PEG) || graphics == Gm45GraphicsPolicy::Integrated {
        let peg_gate = mch.reg(MchBar::PEG_GATE);
        peg_gate.set(peg_gate.get() | (1 << 5) | 1);
        peg.control.set(peg.control.get() | (1 << 18));
        peg.link_control.set(peg.link_control.get() | (1 << 8));
        peg.control.set(peg.control.get() & !(1 << 18));
        // Coreboot polls 0x214[19:16] until PEG is idle. Bound the wait to fail closed.
        wait_clear(&peg.status, PegStatus::BUSY, 100_000)?;
        hb.deven.set(deven.get() & !Deven::PEG::SET.value);
        peg_gate.set(peg_gate.get() & !((1 << 5) | 1));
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
