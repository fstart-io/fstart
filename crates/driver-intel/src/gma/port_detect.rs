use tock_registers::interfaces::{Readable, Writeable};

use super::ddi::DdiPort;
use super::regs::{HOTPLUG_CTL, SHOTPLUG_CTL};
use crate::gma::error::GmaError;
use crate::gma::mmio::Mmio;
use crate::gma::regs::{GmchHotplugRegs, PORT_HOTPLUG_EN as HP_EN, PORT_HOTPLUG_STAT as HP_STAT};
use crate::gma::types::{Cpu, Generation, Port};

const PORT_DETECTED: u32 = HP_STAT::PORT_DETECTED::SET.value;

const PORTB_HOTPLUG_INT_EN: u32 = HP_EN::PORTB_HOTPLUG_INT_EN::SET.value;
const PORTC_HOTPLUG_INT_EN: u32 = HP_EN::PORTC_HOTPLUG_INT_EN::SET.value;
const PORTD_HOTPLUG_INT_EN: u32 = HP_EN::PORTD_HOTPLUG_INT_EN::SET.value;
const SDVOB_HOTPLUG_INT_EN: u32 = HP_EN::SDVOB_HOTPLUG_INT_EN::SET.value;
const SDVOC_HOTPLUG_INT_EN: u32 = HP_EN::SDVOC_HOTPLUG_INT_EN::SET.value;
const CRT_HOTPLUG_INT_EN: u32 = HP_EN::CRT_HOTPLUG_INT_EN::SET.value;
const CRT_HOTPLUG_ACTIVATION_PERIOD_64: u32 = HP_EN::CRT_HOTPLUG_ACTIVATION_PERIOD_64::SET.value;

pub(crate) const PORT_HOTPLUG_EN: usize = 0x61110;

const MAX_PORTS: usize = 10;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct PortDetectState {
    pub valid_ports: [Option<Port>; MAX_PORTS],
    pub valid_len: usize,
    pub hotplug_enable: u32,
}

impl PortDetectState {
    pub const fn is_valid(self, port: Port) -> bool {
        let mut index = 0usize;
        while index < self.valid_len {
            if let Some(candidate) = self.valid_ports[index]
                && candidate as u8 == port as u8
            {
                return true;
            }
            index += 1;
        }
        false
    }

    pub(crate) const fn empty() -> Self {
        Self {
            valid_ports: [None; MAX_PORTS],
            valid_len: 0,
            hotplug_enable: 0,
        }
    }

    pub(crate) const fn push(mut self, port: Port) -> Self {
        if self.valid_len < self.valid_ports.len() {
            self.valid_ports[self.valid_len] = Some(port);
            self.valid_len += 1;
        }
        self
    }
}

const DDI_BUF_CTL_A: usize = 0x64000;
const SFUSE_STRAP: usize = 0xc2014;

pub(crate) fn detect(mmio: &Mmio, cpu: Cpu) -> Option<PortDetectState> {
    match super::caps_for(cpu).generation {
        Generation::I945 | Generation::G45 => Some(legacy_gmch_detected(mmio, cpu)),
        Generation::Ironlake => Some(super::generation::ironlake::port_detect::detect(
            mmio, false,
        )),
        Generation::Haswell => Some(haswell_ports(
            cpu,
            mmio.read32(DDI_BUF_CTL_A),
            mmio.read32(SFUSE_STRAP),
        )),
        // Gen9 uses board wiring and AUX/DDC, not presence straps.
        Generation::Skylake | Generation::Broxton | Generation::Tigerlake => None,
    }
}

/// Arm once, before the first probe. Status bits are write-one-to-clear.
pub(crate) fn initialize(
    mmio: &Mmio,
    cpu: Cpu,
    outputs: &[super::config::OutputConfig],
) -> Option<PortDetectState> {
    match super::caps_for(cpu).generation {
        Generation::I945 | Generation::G45 => Some(initialize_legacy_gmch(mmio, cpu)),
        Generation::Ironlake => Some(super::generation::ironlake::port_detect::detect(mmio, true)),
        Generation::Haswell => {
            let ports = haswell_ports(cpu, mmio.read32(DDI_BUF_CTL_A), mmio.read32(SFUSE_STRAP));
            arm_ddi(mmio, cpu, |port| ports.is_valid(port));
            Some(ports)
        }
        Generation::Skylake => {
            // Avoid programming unconnected ports, notably DDI D on LP parts.
            arm_ddi(mmio, cpu, |port| {
                outputs.iter().any(|output| {
                    output.enabled
                        && DdiPort::from_gen9_port(output.port) == DdiPort::from_gen9_port(port)
                })
            });
            None
        }
        Generation::Broxton | Generation::Tigerlake => None,
    }
}

/// Whether desktop Haswell can drive VGA: Lynx Point-H's DAC is not fused
/// off and DDI A leaves DDI E its lanes. Broadwell has no VGA path here.
pub(crate) fn haswell_vga(cpu: Cpu, mmio: &Mmio) -> bool {
    vga_strapped(cpu, mmio.read32(DDI_BUF_CTL_A), mmio.read32(SFUSE_STRAP))
}

fn vga_strapped(cpu: Cpu, buf_a: u32, fuse: u32) -> bool {
    cpu == Cpu::Haswell
        && buf_a & super::ddi::DDI_BUF_CTL_REG::DDI_A_LANE_CAP::SET.value == 0
        && fuse & super::regs::SFUSE_STRAP::CRT_DAC_DISABLE::SET.value == 0
}

fn haswell_ports(cpu: Cpu, buf_a: u32, fuse: u32) -> PortDetectState {
    use super::ddi::DDI_BUF_CTL_REG;
    use super::regs::SFUSE_STRAP;
    let mut ports = PortDetectState::empty();
    for &port in super::caps_for(cpu).ports {
        let present = match DdiPort::from_port(port) {
            Ok(DdiPort::A) => buf_a & DDI_BUF_CTL_REG::INIT_DISPLAY_DETECT::SET.value != 0,
            Ok(DdiPort::B) => fuse & SFUSE_STRAP::DDI_B::SET.value != 0,
            Ok(DdiPort::C) => fuse & SFUSE_STRAP::DDI_C::SET.value != 0,
            Ok(DdiPort::D) => fuse & SFUSE_STRAP::DDI_D::SET.value != 0,
            _ => port == Port::Vga && vga_strapped(cpu, buf_a, fuse),
        };
        if present {
            ports = ports.push(port);
        }
    }
    ports
}

const HOTPLUG: usize = 0x44030;
const SOUTH_HOTPLUG: usize = 0xc4030;
const SOUTH_STATUS: u32 = SHOTPLUG_CTL::PORTA_HPD_STATUS.val(3).value
    | SHOTPLUG_CTL::PORTB_HPD_STATUS.val(3).value
    | SHOTPLUG_CTL::PORTC_HPD_STATUS.val(3).value
    | SHOTPLUG_CTL::PORTD_HPD_STATUS.val(3).value;

fn arm_ddi(mmio: &Mmio, cpu: Cpu, present: impl Fn(Port) -> bool) {
    let mut clear = SOUTH_STATUS;
    let mut set = 0;
    if present(Port::Edp) {
        if cpu.is_haswell_family() {
            mmio.update32(
                HOTPLUG,
                0,
                HOTPLUG_CTL::INPUT_ENABLE::SET.value | HOTPLUG_CTL::STATUS.val(3).value,
            );
        } else {
            set |= SHOTPLUG_CTL::PORTA_HPD_STATUS.val(3).value;
        }
        if !cpu.is_haswell_family() || cpu.is_haswell_lp() {
            set |= SHOTPLUG_CTL::PORTA_HPD_ENABLE::SET.value;
        }
    }
    for (port, enable, status) in [
        (
            Port::DpB,
            SHOTPLUG_CTL::PORTB_HPD_ENABLE,
            SHOTPLUG_CTL::PORTB_HPD_STATUS,
        ),
        (
            Port::DpC,
            SHOTPLUG_CTL::PORTC_HPD_ENABLE,
            SHOTPLUG_CTL::PORTC_HPD_STATUS,
        ),
        (
            Port::DpD,
            SHOTPLUG_CTL::PORTD_HPD_ENABLE,
            SHOTPLUG_CTL::PORTD_HPD_STATUS,
        ),
    ] {
        if port == Port::DpD && cpu.is_haswell_lp() {
            continue;
        }
        if present(port) {
            set |= enable.val(1).value | status.val(3).value;
        } else if cpu.is_haswell_family() {
            clear |= enable.val(1).value;
        }
    }
    mmio.update32(SOUTH_HOTPLUG, clear, set);
}

pub(crate) fn ddi_hotplug(
    mmio: &Mmio,
    generation: Generation,
    port: Port,
) -> Result<bool, GmaError> {
    let ddi = if generation == Generation::Haswell {
        DdiPort::from_port(port)?
    } else {
        DdiPort::from_gen9_port(port)?
    };
    let (reg, all, status, long) = if ddi == DdiPort::A && generation == Generation::Haswell {
        let mask = HOTPLUG_CTL::STATUS.val(3).value;
        (HOTPLUG, mask, mask, HOTPLUG_CTL::STATUS.val(2).value)
    } else {
        let field = match ddi {
            DdiPort::A => SHOTPLUG_CTL::PORTA_HPD_STATUS,
            DdiPort::B => SHOTPLUG_CTL::PORTB_HPD_STATUS,
            DdiPort::C => SHOTPLUG_CTL::PORTC_HPD_STATUS,
            DdiPort::D => SHOTPLUG_CTL::PORTD_HPD_STATUS,
            DdiPort::E => return Err(GmaError::UnsupportedPort),
        };
        (
            SOUTH_HOTPLUG,
            SOUTH_STATUS,
            field.val(3).value,
            field.val(2).value,
        )
    };
    let value = mmio.read32(reg);
    // Status is write-one-to-clear. Never acknowledge a sibling's event.
    if value & status != 0 {
        mmio.write32(reg, (value & !all) | status);
    }
    Ok(value & long != 0)
}

pub(crate) const fn legacy_gmch_detect_state(
    cpu: Cpu,
    hdmib: u32,
    hdmic: u32,
    dpb: u32,
    dpc: u32,
    dpd: u32,
) -> PortDetectState {
    // Gen3 (i945/i945GM/Pineview) exposes VGA and, on mobile parts only, LVDS;
    // there are no digital ports (libgfxinit `common/i945/port_detect.adb`).
    if matches!(
        cpu,
        Cpu::I945G | Cpu::I945GM | Cpu::Pineview | Cpu::PineviewM
    ) {
        let mut state = PortDetectState {
            valid_ports: [None; MAX_PORTS],
            valid_len: 0,
            hotplug_enable: CRT_HOTPLUG_INT_EN | CRT_HOTPLUG_ACTIVATION_PERIOD_64,
        }
        .push(Port::Vga);
        if matches!(cpu, Cpu::I945GM | Cpu::PineviewM) {
            state = state.push(Port::Lvds);
        }
        return state;
    }

    let mut state = PortDetectState {
        valid_ports: [None; MAX_PORTS],
        valid_len: 0,
        hotplug_enable: CRT_HOTPLUG_INT_EN | CRT_HOTPLUG_ACTIVATION_PERIOD_64,
    }
    .push(Port::Vga);

    if matches!(cpu, Cpu::Gm965 | Cpu::Gm45) {
        state = state.push(Port::Lvds);
    }
    // libgfxinit skips all digital port probing on GM965 (`if not GMCH_GM965`).
    if matches!(cpu, Cpu::Gm965) {
        return state;
    }
    if (hdmib & PORT_DETECTED) != 0 {
        state = state.push(Port::HdmiA);
        state.hotplug_enable |= SDVOB_HOTPLUG_INT_EN;
    }
    if (hdmic & PORT_DETECTED) != 0 {
        state = state.push(Port::HdmiB);
        state.hotplug_enable |= SDVOC_HOTPLUG_INT_EN;
    }
    if (dpb & PORT_DETECTED) != 0 {
        state = state.push(Port::DpA);
        state.hotplug_enable |= PORTB_HOTPLUG_INT_EN;
    }
    if (dpc & PORT_DETECTED) != 0 {
        state = state.push(Port::DpB);
        state.hotplug_enable |= PORTC_HOTPLUG_INT_EN;
    }
    if (dpd & PORT_DETECTED) != 0 {
        state = state.push(Port::DpC);
        state.hotplug_enable |= PORTD_HOTPLUG_INT_EN;
    }
    state
}

pub(crate) fn initialize_legacy_gmch(mmio: &Mmio, cpu: Cpu) -> PortDetectState {
    let state = legacy_gmch_detected(mmio, cpu);
    hotplug_regs(mmio).enable.set(state.hotplug_enable);
    state
}

pub(crate) fn legacy_gmch_detected(mmio: &Mmio, cpu: Cpu) -> PortDetectState {
    legacy_gmch_detect_state(
        cpu,
        mmio.read32(crate::gma::port::GMCH_HDMIB),
        mmio.read32(crate::gma::port::GMCH_HDMIC),
        mmio.read32(crate::gma::port::GMCH_DPB),
        mmio.read32(crate::gma::port::GMCH_DPC),
        mmio.read32(crate::gma::port::GMCH_DPD),
    )
}

pub(crate) fn hotplug_detect(mmio: &Mmio, port: Port) -> Result<bool, GmaError> {
    let mask = hotplug_status_mask(port)?;
    let regs = hotplug_regs(mmio);
    let status = regs.status.get();
    let detected = (status & mask) != 0;
    if detected {
        regs.status.set(mask);
        let _ = regs.status.get();
    }
    Ok(detected)
}

pub(crate) fn clear_hotplug_detect(mmio: &Mmio, port: Port) -> Result<(), GmaError> {
    hotplug_detect(mmio, port).map(|_| ())
}

fn hotplug_regs(mmio: &Mmio) -> &'static GmchHotplugRegs {
    // SAFETY: callers pass the validated and decoded GMA display MMIO window;
    // PORT_HOTPLUG_EN/STAT are the adjacent legacy GMCH hotplug registers.
    unsafe { mmio.reg_block::<GmchHotplugRegs>(PORT_HOTPLUG_EN) }
}

const fn hotplug_status_mask(port: Port) -> Result<u32, GmaError> {
    match port {
        Port::DpA => Ok(HP_STAT::PORTB_HOTPLUG_STATUS.val(3).value),
        Port::DpB => Ok(HP_STAT::PORTC_HOTPLUG_STATUS.val(3).value),
        Port::DpC => Ok(HP_STAT::PORTD_HOTPLUG_STATUS.val(3).value),
        Port::HdmiA => Ok(HP_STAT::PORT_DETECTED::SET.value),
        Port::HdmiB => Ok(HP_STAT::SDVOC_HOTPLUG_STATUS::SET.value),
        Port::Vga => Ok(HP_STAT::CRT_HOTPLUG_STATUS::SET.value),
        Port::Lvds | Port::Edp | Port::HdmiC | Port::HdmiD | Port::DpD => {
            Err(GmaError::UnsupportedPort)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ddi_scan_keeps_the_panel_and_both_protocols_on_strapped_ports() {
        let ports = haswell_ports(Cpu::HaswellUlt, 1, 0b101);
        assert!(ports.is_valid(Port::Edp));
        assert!(ports.is_valid(Port::HdmiA) && ports.is_valid(Port::DpB));
        assert!(!ports.is_valid(Port::HdmiB) && !ports.is_valid(Port::DpC));
        assert!(!ports.is_valid(Port::DpD));
    }

    #[test]
    fn vga_needs_the_dac_and_the_lanes_of_ddi_e() {
        assert!(haswell_ports(Cpu::Haswell, 0, 0).is_valid(Port::Vga));
        assert!(!haswell_ports(Cpu::Haswell, 1 << 4, 0).is_valid(Port::Vga));
        assert!(!haswell_ports(Cpu::Haswell, 0, 1 << 6).is_valid(Port::Vga));
        assert!(!haswell_ports(Cpu::HaswellUlt, 0, 0).is_valid(Port::Vga));
        // The board's list must still pass, or Broadwell loses every output.
        let outputs = [Port::Vga, Port::HdmiA].map(|port| crate::gma::OutputConfig {
            port,
            enabled: true,
        });
        assert!(crate::gma::validate_outputs(Cpu::Broadwell, &outputs).is_ok());
        let broadwell = haswell_ports(Cpu::Broadwell, 0, 1 << 2);
        assert!(!broadwell.is_valid(Port::Vga) && broadwell.is_valid(Port::HdmiA));
    }

    #[test]
    fn gm965_accepts_vga_and_lvds_without_digital_detect_bits() {
        let state = legacy_gmch_detect_state(Cpu::Gm965, 0, 0, 0, 0, 0);
        assert!(state.is_valid(Port::Vga));
        assert!(state.is_valid(Port::Lvds));
        assert!(!state.is_valid(Port::HdmiA));
        assert_eq!(
            state.hotplug_enable,
            CRT_HOTPLUG_INT_EN | CRT_HOTPLUG_ACTIVATION_PERIOD_64
        );
    }

    #[test]
    fn gen3_detects_vga_and_only_mobile_lvds() {
        let i945g = legacy_gmch_detect_state(Cpu::I945G, 0, 0, 0, 0, 0);
        assert!(i945g.is_valid(Port::Vga));
        assert!(!i945g.is_valid(Port::Lvds));
        assert!(!i945g.is_valid(Port::HdmiA));

        for mobile in [Cpu::I945GM, Cpu::PineviewM] {
            let state = legacy_gmch_detect_state(mobile, 0, 0, 0, 0, 0);
            assert!(state.is_valid(Port::Vga));
            assert!(state.is_valid(Port::Lvds));
            assert_eq!(
                state.hotplug_enable,
                CRT_HOTPLUG_INT_EN | CRT_HOTPLUG_ACTIVATION_PERIOD_64
            );
        }

        let pineview = legacy_gmch_detect_state(Cpu::Pineview, 0, 0, 0, 0, 0);
        assert!(!pineview.is_valid(Port::Lvds));
    }

    #[test]
    fn gm965_never_probes_digital_ports() {
        let state = legacy_gmch_detect_state(
            Cpu::Gm965,
            PORT_DETECTED,
            PORT_DETECTED,
            PORT_DETECTED,
            PORT_DETECTED,
            PORT_DETECTED,
        );
        assert!(state.is_valid(Port::Vga));
        assert!(state.is_valid(Port::Lvds));
        assert!(!state.is_valid(Port::HdmiA));
        assert!(!state.is_valid(Port::DpA));
        assert_eq!(
            state.hotplug_enable,
            CRT_HOTPLUG_INT_EN | CRT_HOTPLUG_ACTIVATION_PERIOD_64
        );
    }

    #[test]
    fn digital_detect_bits_enable_matching_hotplug_sources() {
        let state = legacy_gmch_detect_state(Cpu::G45, PORT_DETECTED, 0, PORT_DETECTED, 0, 0);
        assert!(state.is_valid(Port::Vga));
        assert!(!state.is_valid(Port::Lvds));
        assert!(state.is_valid(Port::HdmiA));
        assert!(state.is_valid(Port::DpA));
        assert_ne!(state.hotplug_enable & SDVOB_HOTPLUG_INT_EN, 0);
        assert_ne!(state.hotplug_enable & PORTB_HOTPLUG_INT_EN, 0);
    }
}
