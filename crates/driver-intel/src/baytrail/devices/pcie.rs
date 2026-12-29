use super::Function;
use fstart_pci::ecam::EcamDevice;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PcieConfig {
    /// Ports the board wires; port 1 must stay on while any other is.
    pub ports: [bool; 4],
    pub clkreq: bool,
}

impl PcieConfig {
    pub const fn new() -> Self {
        Self {
            ports: [true; 4],
            clkreq: false,
        }
    }
}

impl Default for PcieConfig {
    fn default() -> Self {
        Self::new()
    }
}

const XCAP: u16 = 0x40;
const SI: u32 = 1 << 24;
const DCAP: u16 = 0x44;
const DCTL_DSTS: u16 = 0x48;
const LCAP: u16 = 0x4c;
const L1EXIT_SHIFT: u32 = 15;
const LCTL: u16 = 0x50;
const CCC: u16 = 1 << 6;
const RL: u16 = 1 << 5;
const LD: u32 = 1 << 4;
const SLCAP: u16 = 0x54;
const SLCTL_SLSTS: u16 = 0x58;
const PDS: u32 = 1 << 22;
const DCAP2: u16 = 0x64;
const DSTS2: u16 = 0x68;
const CHCFG: u16 = 0xd0;
const MPC2: u16 = 0xd4;
const MPC: u16 = 0xd8;
const RPPGEN: u16 = 0xe0;
const PWRCTL: u16 = 0xe8;
const PHYCTL2_IOSFBCTL: u16 = 0xf4;
const PLL_OFF_EN: u32 = 1 << 8;
const STRPFUSECFG: u16 = 0xfc;
const AERCH: u16 = 0x100;
const NFTS: u16 = 0x314;
const CFG2: u16 = 0x320;
const PCIEDBG: u16 = 0x324;
const PCIESTS1: u16 = 0x328;
const PCIEALC: u16 = 0x338;
const RTP: u16 = 0x33c;
const PHYCTL4: u16 = 0x408;
const SQDIS: u32 = 1 << 27;

fn port(n: u8) -> EcamDevice {
    Function::PciePort(n).device()
}

fn strapped(strpfusecfg: u32, n: u8) -> bool {
    let lanes = (strpfusecfg >> 14) & 3;
    match n {
        2 => lanes == 0,
        3 => lanes != 3,
        4 => lanes < 2,
        _ => true,
    }
}

fn slot_present(device: &EcamDevice) -> bool {
    device.or32(XCAP, SI);
    device.read32(SLCTL_SLSTS) & PDS != 0
}

#[derive(Debug, Clone, Copy, Default)]
pub struct PcieState {
    /// PLL_OFF_EN of port 1 shifts every port's L1 exit latency.
    pub pll_off: bool,
    pub enabled: [bool; 4],
    /// Ports with a device present (`SLCTL_SLSTS.PDS`). Port 1 may stay
    /// enabled without a device solely so function 0 remains visible for
    /// populated ports 2-4; we must not burn a 50 ms link-wait timeout on it.
    pub populated: [bool; 4],
}

pub fn enable(config: &PcieConfig) -> PcieState {
    let mut state = PcieState::default();
    let first = port(1);
    if !first.is_present() {
        return state;
    }
    state.pll_off = first.read32(PHYCTL2_IOSFBCTL) & PLL_OFF_EN != 0;
    let strpfusecfg = first.read32(STRPFUSECFG);

    let mut present = [false; 4];
    for n in 1..=4u8 {
        let i = usize::from(n - 1);
        let device = port(n);
        if device.is_present() {
            present[i] = true;
            state.populated[i] = slot_present(&device);
        }
    }

    let any_other_populated = state.populated[1..].iter().any(|&p| p);
    let mut quiesce_mask = 0u8;
    for n in 1..=4u8 {
        let i = usize::from(n - 1);
        if !present[i] {
            continue;
        }
        let device = port(n);
        let mut enabled = config.ports[i] && strapped(strpfusecfg, n);
        if !state.populated[i] {
            fstart_log::debug!("baytrail: no PCIe device behind port {}", n);
            // Port 1 stays while another port has a device.
            if n != 1 || !any_other_populated {
                device.or32(PCIEALC, 1 << 26);
                quiesce_mask |= 1 << i;
                enabled = false;
            }
        } else if !enabled {
            device.or32(LCTL, LD);
        }
        state.enabled[i] = enabled;
    }

    // Poll all empty ports being quiesced concurrently instead of burning up
    // to 50 ms sequentially per port (coreboot `no_dev_behind_port`).
    if quiesce_mask != 0 {
        let mut pending = quiesce_mask;
        for _ in 0..5_000 {
            for n in 1..=4u8 {
                let bit = 1u8 << (n - 1);
                if pending & bit != 0 && port(n).read32(PCIESTS1) & 0x1f00_0000 == 1 << 24 {
                    pending &= !bit;
                }
            }
            if pending == 0 {
                break;
            }
            fstart_arch::x86::udelay(10);
        }
        for n in 1..=4u8 {
            if quiesce_mask & (1u8 << (n - 1)) != 0 {
                port(n).or32(PHYCTL4, SQDIS);
            }
        }
    }

    // Port 1 is function 0 of 1c: hiding it hides every other port.
    if !state.enabled[0] && state.enabled[1..].iter().any(|&enabled| enabled) {
        fstart_log::warn!("baytrail: keeping PCIe port 1 for the ports behind it");
        state.enabled[0] = true;
    }
    for n in 1..=4u8 {
        if present[usize::from(n - 1)] {
            super::set_enabled(Function::PciePort(n), state.enabled[usize::from(n - 1)]);
        }
    }
    state
}

pub fn init(config: &PcieConfig, state: &PcieState) {
    for n in 1..=4u8 {
        let device = port(n);
        if !state.enabled[usize::from(n - 1)] || !device.is_present() {
            continue;
        }
        device.and32(DCAP2, !(0x3 << 18 | 1 << 11));
        device.and32(DSTS2, !(3 << 13 | 1 << 10));
        device.and32(DCAP, !0x7);
        device.and32(PHYCTL2_IOSFBCTL, !(3 << 14 | 3 << 12 | 3 << 26));
        let shift = L1EXIT_SHIFT + u32::from(state.pll_off);
        device.modify32(LCAP, !(0x7 << L1EXIT_SHIFT), 2 << shift);
        device.or16(LCTL, CCC);
        device.write32(NFTS, 0x743a_361b);
        device.modify32(MPC, !(0x7 << 15), 0x3 << 15);
        device.modify32(RTP, 0xff00_0000, 0x0085_4c74);
        device.or16(MPC2, 1 << 11 | 1 << 6);
        device.modify32(CHCFG, !(1 << 24), 1 << 15 | 1 << 14);
        device.modify32(CFG2, !(0x7 << 6), 1 << 22 | 3 << 6);
        device.or16(MPC2, 1 << 1);
        device.or32(AERCH, 1 << 16 | 1 << 0);
        device.write16(DSTS2, (device.read16(DSTS2) & !(1 << 4)) | 0x6);
        device.or16(DCTL_DSTS, 0xf);
        device.or32(0x34, 0);
        device.or32(0x80, 0);
        device.or16(LCTL, RL);
        device.modify32(
            SLCAP,
            !(1 << 6 | 1 << 5),
            1 << 15 | 100 << 7 | u32::from(n - 1) << 19,
        );
        device.or32(RPPGEN, 1 << 9 | 1 << 8 | 1 << 15);
        device.or32(PWRCTL, 1 << 1 | 1 << 0);
        device.or32(PCIEDBG, 1 << 5);
        if n == 1 {
            let mut gating = 1 << 11 | 1 << 10;
            if config.clkreq {
                gating |= 1 << 13 | 1 << 12;
            }
            device.or32(RPPGEN, gating);
        }
    }
}

pub fn wait_for_links(state: &PcieState) {
    let mut pending = 0u8;
    for n in 1..=4u8 {
        let i = usize::from(n - 1);
        if state.enabled[i] && state.populated[i] {
            pending |= 1 << i;
        }
    }
    if pending == 0 {
        return;
    }
    for _ in 0..5_000 {
        for n in 1..=4u8 {
            let bit = 1u8 << (n - 1);
            if pending & bit != 0 && port(n).read32(LCTL) & (1 << 29) != 0 {
                pending &= !bit;
            }
        }
        if pending == 0 {
            break;
        }
        fstart_arch::x86::udelay(10);
    }
}
