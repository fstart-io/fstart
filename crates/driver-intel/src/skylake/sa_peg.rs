// SPDX-License-Identifier: MIT OR Apache-2.0
//! Native PEG pre-memory services, not PCI resource allocation or memory init.
//! Opaque recipes are source values, never measurements. Native silent poll
//! exhaustion is fatal here after the source recovery attempts. No rollback of
//! training/power transitions is claimed. Bus numbers alone are restored.
use super::{
    cpu::{Cpu, Package},
    dmi_registers::{
        Bundle1, Bundle2, Bundle3, Bundle4, BundleSpare, EqPreset, Lane0, Lane1, LaneIo, LaneTx,
        LinkControl2, LinkStatus, Nfts, SaMsrio, VcStatus,
    },
    registers::mch_registers::{self, Interface as _},
    sa_dmi,
    sa_registers::{DEVEN, GGC, GraphicsControl},
};
use crate::sunrise_point::pmc::MemoryBootMode;
use embedded_hal::delay::DelayNs;
use fstart_arch::x86::cpu::msr::{Msr, MsrAccess};
use fstart_core::mmio::{MmioBus, RegisterArrayExt as _};
use fstart_core::services::poll_tries;
use fstart_pci::{EcamDevice, PciAddress, ecam_host::PciEcam};
use tock_registers::{
    Read, RegisterArray, Write,
    interfaces::{ReadWriteable, Readable, Writeable},
    register_bitfields, register_map,
};

register_bitfields![u8,
    /// PCIe Slot Status (0xba, 8-bit).
    PegSlotStatus [
        PRESENCE_DETECT OFFSET(6) NUMBITS(1) []
    ],
    /// PEG power-down gate (0xc20, 8-bit).
    PegC20 [
        DISABLE_BITS OFFSET(4) NUMBITS(2) []
    ]
];

register_bitfields![u16,
    /// PCIe Link Control (0xb0, 16-bit).
    PegLinkControl [
        LINK_DISABLE OFFSET(4) NUMBITS(1) [],
        RETRAIN OFFSET(5) NUMBITS(1) []
    ],
    /// PCIe Link Status 2 (0xd2, 16-bit).
    PegLinkStatus2 [
        EQ_COMPLETE OFFSET(1) NUMBITS(1) []
    ]
];

register_bitfields![u32,
    /// PCIe Link Capabilities (0xac, 32-bit).
    PegLinkCap [
        MAX_SPEED OFFSET(0) NUMBITS(4) [],
        MAX_WIDTH OFFSET(4) NUMBITS(6) []
    ],
    /// PEG 0x208 control (32-bit).
    Peg208 [
        FIELD30 OFFSET(30) NUMBITS(2) []
    ],
    /// PEG LTSSM state (0x214, 32-bit).
    PegLtssm [
        STATE OFFSET(16) NUMBITS(4) [
            L0 = 7
        ]
    ],
    /// PEG lane width control (0x224, 32-bit).
    PegWidthControl [
        MASK OFFSET(0) NUMBITS(5) []
    ],
    /// PEG config 4 (0x258, 32-bit).
    PegCfg4 [
        BIT29 OFFSET(29) NUMBITS(1) []
    ],
    /// PEG config 5 (0x25c, 32-bit).
    PegCfg5 [
        BIT9 OFFSET(9) NUMBITS(1) []
    ],
    /// PEG 0x490 control (32-bit).
    Peg490 [
        BIT28 OFFSET(28) NUMBITS(1) []
    ],
    /// PEG bifurcation strap (0x504, 32-bit).
    PegStrap [
        BIFURCATION OFFSET(16) NUMBITS(2) []
    ],
    /// PEG bundle 0x918 control (32-bit).
    PegBundle5 [
        BITS2_3 OFFSET(2) NUMBITS(2) []
    ],
    /// PEG 0xc24 control (32-bit).
    PegC24 [
        BIT16 OFFSET(16) NUMBITS(1) []
    ],
    /// PEG 0xcd4 control (32-bit).
    PegCd4 [
        FIELD24 OFFSET(24) NUMBITS(7) []
    ],
    /// PEG lane reversal strap (0xd0c, 32-bit).
    PegLaneReversal [
        REVERSED OFFSET(20) NUMBITS(1) []
    ],
    /// PEG 0xd20 disable control (32-bit).
    PegD20 [
        DISABLE OFFSET(30) NUMBITS(1) []
    ],
    /// PEG 0xd2c clock/link control (32-bit).
    PegD2c [
        CLOCK_GATE OFFSET(27) NUMBITS(3) [],
        BIT31 OFFSET(31) NUMBITS(1) []
    ],
    /// PEG 0xd98 equalization trigger (32-bit).
    PegD98 [
        ENABLE OFFSET(0) NUMBITS(1) []
    ],
    /// PEG 0xdd8 equalization config (32-bit).
    PegEqConfig [
        EXTEIEOS OFFSET(0) NUMBITS(1) [],
        PHASE2_BYPASS OFFSET(15) NUMBITS(1) [],
        FIELD20 OFFSET(20) NUMBITS(6) [],
        FIELD26 OFFSET(26) NUMBITS(6) []
    ],
    /// PEG bundle ICOMP control (0xe04 + b*0x20, 32-bit).
    PegIcomp [
        DISABLE OFFSET(17) NUMBITS(1) []
    ]
];

register_map! {
    #![bus(MmioBus)]
    peg_tx_lane {
        0x00 => _,
        0x0c => control: LaneTx::Register { Read, Write },
    },
    peg_io_lane {
        0x00 => _,
        0x08 => control: LaneIo::Register { Read, Write },
        0x0c => _: 4,
    },
    peg_bundle {
        0x00 => _,
        0x04 => cfg1: Bundle1::Register { Read, Write },
        0x08 => cfg2: Bundle2::Register { Read, Write },
        0x0c => cfg3: Bundle3::Register { Read, Write },
        0x10 => cfg4: Bundle4::Register { Read, Write },
        0x14 => _,
        0x18 => cfg5: PegBundle5::Register { Read, Write },
        0x1c => spare: BundleSpare::Register { Read, Write },
    },
    peg_lane {
        0x00 => cfg0: Lane0::Register { Read, Write },
        0x04 => cfg1: Lane1::Register { Read, Write },
        0x08 => _: 8,
    },
    peg_icomp_bundle {
        0x00 => _,
        0x04 => control: PegIcomp::Register { Read, Write },
        0x08 => _: 0x18,
    },
    /// Skylake PEG root-port ECAM configuration space (0:1.0..2, 4 KiB).
    peg_port {
        0x000 => _,
        0x00a => class_code: u16 { Read },
        0x00c => _,
        0x018 => buses: u32 { Read, Write },
        0x01c => _,
        0x0ac => link_cap: PegLinkCap::Register { Read, Write },
        0x0b0 => link_control: PegLinkControl::Register { Read, Write },
        0x0b2 => link_status: LinkStatus::Register { Read },
        0x0b4 => _,
        0x0ba => slot_status: PegSlotStatus::Register { Read },
        0x0bb => _,
        0x0d0 => link_control2: LinkControl2::Register { Read, Write },
        0x0d2 => link_status2: PegLinkStatus2::Register { Read },
        0x0d4 => _,
        0x11a => vc0_status: VcStatus::Register { Read },
        0x11c => _,
        0x208 => peg_208: Peg208::Register { Read, Write },
        0x20c => _,
        0x214 => ltssm: PegLtssm::Register { Read },
        0x218 => _,
        0x224 => width_control: PegWidthControl::Register { Read, Write },
        0x228 => _,
        0x22c => nfts: Nfts::Register { Read, Write },
        0x230 => _,
        0x258 => cfg4: PegCfg4::Register { Read, Write },
        0x25c => cfg5: PegCfg5::Register { Read, Write },
        0x260 => _,
        0x464 => disable_status: u32 { Read },
        0x468 => _,
        0x490 => peg_490: Peg490::Register { Read, Write },
        0x494 => _,
        0x504 => strap: PegStrap::Register { Read },
        0x508 => _,
        0x700 => tx: [peg_tx_lane; 16],
        0x800 => io: [peg_io_lane; 16],
        0x900 => bundle: [peg_bundle; 8],
        0xa00 => lane: [peg_lane; 16],
        0xb00 => _,
        0xc20 => peg_c20: PegC20::Register { Read, Write },
        0xc21 => _,
        0xc24 => peg_c24: PegC24::Register { Read, Write },
        0xc28 => _,
        0xcd4 => peg_cd4: PegCd4::Register { Read, Write },
        0xcd8 => _,
        0xd0c => lane_reversal: PegLaneReversal::Register { Read },
        0xd10 => _,
        0xd20 => peg_d20: PegD20::Register { Read, Write },
        0xd24 => _,
        0xd2c => peg_d2c: PegD2c::Register { Read, Write },
        0xd30 => _,
        0xd98 => peg_d98: PegD98::Register { Read, Write },
        0xd9c => _,
        0xda0 => eq_preset: [EqPreset::Register; 8] { Read, Write },
        0xdc0 => recipe_dc0: [u32; 6] { Read, Write },
        0xdd8 => eq_config: PegEqConfig::Register { Read, Write },
        0xddc => recipe_ddc: u32 { Read, Write },
        0xde0 => _,
        0xe00 => icomp: [peg_icomp_bundle; 8],
        0xf00 => _: 0x100,
    }
}

use peg_bundle::Interface as _;
use peg_icomp_bundle::Interface as _;
use peg_io_lane::Interface as _;
use peg_lane::Interface as _;
use peg_port::Interface as _;
use peg_tx_lane::Interface as _;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    Dmi(sa_dmi::Error),
    BadPolicy,
    Capacity,
    BusInUse,
    InvalidPort,
    InvalidEndpoint,
    CapabilityChain,
    LinkTimeout(u8),
    EqualizationTimeout(u8),
    Degraded(u8),
    DisableTimeout(u8),
}

/// Source devicetree enables, supplied as immutable board facts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Devices {
    pub peg: [bool; 3],
    pub igd: bool,
    pub thermal: bool,
    pub imaging: bool,
    pub chap: bool,
    pub gmm: bool,
}
impl Devices {
    fn deven(self) -> u32 {
        1 | (u32::from(self.igd) << 4)
            | (u32::from(self.thermal) << 7)
            | (u32::from(self.imaging) << 10)
            | (u32::from(self.chap) << 14)
            | (u32::from(self.gmm) << 15)
            | (u32::from(self.peg[0]) << 3)
            | (u32::from(self.peg[1]) << 2)
            | (u32::from(self.peg[2]) << 1)
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum MaxWidth {
    #[default]
    Auto,
    X1,
    X2,
    X4,
    X8,
}
impl MaxWidth {
    const fn lanes(self) -> Option<u8> {
        match self {
            Self::Auto => None,
            Self::X1 => Some(1),
            Self::X2 => Some(2),
            Self::X4 => Some(4),
            Self::X8 => Some(8),
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct Policy {
    pub devices: Devices,
    pub max_width: [MaxWidth; 3],
    /// One-ms samples for each link/EQ phase (native:100).
    pub poll_ms: u16,
    /// 100-us samples for disabling a controller (native:1000).
    pub disable_polls: u16,
}
impl Policy {
    pub(crate) fn validate(self) -> Result<(), Error> {
        if self.poll_ms == 0 || self.disable_polls == 0 {
            return Err(Error::BadPolicy);
        }
        Ok(())
    }
}

/// Stage-owned UC resources; does not initialize the full PCI allocator.
pub struct Resources<'a> {
    pub(crate) root: fstart_pci::PciRootInfo,
    mapped_bytes: usize,
    pub(crate) mch: mch_registers::Real,
    _owner: core::marker::PhantomData<&'a ()>,
}
impl<'a> Resources<'a> {
    /// # Safety
    /// Exclusively own the mapped bus-zero ECAM prefix and whole fixed MCHBAR.
    /// Both mappings must refer to this same SA, be UC, and remain live for
    /// `'a`. No other enumerator/DMA user may own temporary downstream buses.
    /// Actual PMC boot classification is required by each operation.
    pub unsafe fn new(pci: &'a PciEcam, mch: mch_registers::Real) -> Self {
        Self {
            root: fstart_pci::PciRootInfo {
                segment: 0,
                ecam_base: pci.ecam_base(),
                bus_start: pci.bus_start(),
                bus_end: pci.bus_end(),
            },
            mapped_bytes: pci.ecam_size() as usize,
            mch,
            _owner: core::marker::PhantomData,
        }
    }

    /// Bind the same configuration-space service without a full PCI allocator
    /// and its device/resource arrays in CAR.
    /// # Safety
    /// Same mapping, ownership and temporary-bus requirements as new().
    pub unsafe fn from_ecam(
        root: fstart_pci::PciRootInfo,
        mapped_bytes: usize,
        mch: mch_registers::Real,
    ) -> Result<Self, Error> {
        if root.segment != 0
            || root.bus_start != 0
            || root.bus_end < 1
            || root.ecam_base == 0
            || root.ecam_base & 0xfffff != 0
            || mapped_bytes < (usize::from(root.bus_end) + 1) << 20
            || root.ecam_base.checked_add(mapped_bytes as u64).is_none()
        {
            return Err(Error::Capacity);
        }
        Ok(Self {
            root,
            mapped_bytes,
            mch,
            _owner: core::marker::PhantomData,
        })
    }

    pub(crate) fn dev(&self, bus: u8, dev: u8, function: u8) -> Result<EcamDevice, Error> {
        EcamDevice::from_root(
            self.root,
            self.mapped_bytes,
            PciAddress::new(0, bus, dev, function),
        )
        .ok_or(Error::Capacity)
    }
    pub(crate) fn sa(&self) -> Result<EcamDevice, Error> {
        self.dev(0, 0, 0)
    }
    fn port(&self, function: u8) -> EcamDevice {
        self.dev(0, 1, function).expect("validated bus zero")
    }
    fn port_regs(&self, function: u8) -> peg_port::Real<MmioBus> {
        // SAFETY: `Resources` owns the mapped UC bus-zero ECAM window for `'a`
        // and `peg_port` matches the 4 KiB 0:1.f config space layout.
        unsafe { self.port(function).reg_map() }
    }
    pub(crate) fn validate(
        &self,
        dmi: &sa_dmi::Dmi<'_>,
        cpu: Cpu,
        mode: MemoryBootMode,
        policy: sa_dmi::Policy,
    ) -> Result<(), Error> {
        // Bus 1 is mandatory for genuine endpoint config discovery. The
        // mapping may be a prefix of the physical PCIEXBAR resource.
        if self.root.bus_start != 0
            || self.root.bus_end < 1
            || u16::from(self.root.bus_end) >= policy.ecam.buses
            || (self.mapped_bytes as u64) < (u64::from(self.root.bus_end) + 1) << 20
        {
            return Err(Error::Capacity);
        }
        dmi.preflight(&self.sa()?, cpu, mode, policy)
            .map_err(Error::Dmi)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PortState {
    #[default]
    Absent,
    Disabled,
    Empty,
    Active,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Link {
    pub function: u8,
    pub state: PortState,
    pub speed: u8,
    pub width: u8,
    pub endpoint_speed: u8,
    pub endpoint_width: u8,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Outcome {
    pub controller_present: bool,
    pub links: [Link; 3],
    pub disabled: u8,
}
#[derive(Clone, Copy, Default)]
struct Root {
    function: u8,
    width: u8,
    start: u8,
    reverse: bool,
    present: bool,
    ep_speed: u8,
    max_width: u8,
    ep_width: u8,
    max_speed: u8,
}
impl Root {
    fn bundles(self, first: u8, end: u8) -> u8 {
        let mut mask = 0;
        for i in first..end {
            let lane = if self.reverse {
                self.start - i
            } else {
                self.start + i
            };
            mask |= 1 << (lane / 2);
        }
        mask
    }
}

impl Resources<'_> {
    fn roots(&self) -> Result<([Root; 3], usize), Error> {
        let p0 = self.port_regs(0);
        let widths = match p0.strap().read(PegStrap::BIFURCATION) {
            0 => [8, 4, 4],
            2 => [8, 8, 0],
            _ => [16, 0, 0],
        };
        let reverse = p0.lane_reversal().is_set(PegLaneReversal::REVERSED);
        let mut start = if reverse { 15i16 } else { 0 };
        let mut roots = [Root::default(); 3];
        let mut count = 0;
        for f in 0..3u8 {
            let width = widths[f as usize];
            if width == 0 || !self.port(f).is_present() {
                continue;
            }
            let regs = self.port_regs(f);
            if self.port(f).vendor_id() != 0x8086 || regs.class_code().get() != 0x0604 {
                return Err(Error::InvalidPort);
            }
            roots[count] = Root {
                function: f,
                width,
                start: start as u8,
                reverse,
                max_speed: regs.link_cap().read(PegLinkCap::MAX_SPEED) as u8,
                ..Root::default()
            };
            start += if reverse {
                -(i16::from(width))
            } else {
                i16::from(width)
            };
            count += 1;
        }
        Ok((roots, count))
    }
    fn recipe(&self, cpu: Cpu, msrs: &impl MsrAccess) {
        let p = self.port_regs(0);
        for i in 0..8 {
            let b = p.bundle().get(i).expect("bundle index 0..8");
            b.cfg1().modify(Bundle1::IGACQ.val(0));
            b.cfg2().modify(
                Bundle2::RXVCMDSSEL.val(1)
                    + Bundle2::TXEQCUR.val(0x2a)
                    + Bundle2::TXEQPOSTCUR.val(0xc)
                    + Bundle2::TXEQPRECUR.val(8),
            );
            b.cfg3()
                .modify(Bundle3::RXRTBIN.val(3) + Bundle3::TXRTBIN.val(4) + Bundle3::PGTRK.val(8));
            b.cfg4().modify(
                Bundle4::G2RXCTLEPEAK.val(2)
                    + Bundle4::SPARE.val(0x30)
                    + Bundle4::G3RXCTLEPEAK.val(0),
            );
        }
        for i in 0..16 {
            let lane = p.lane().get(i).expect("lane index 0..16");
            let tx = p.tx().get(i).expect("tx index 0..16");
            let io = p.io().get(i).expect("io index 0..16");
            lane.cfg0().modify(Lane0::G23RXVREF.val(0xa));
            lane.cfg1().modify(Lane1::CDRPDDATMODE::SET);
            tx.control()
                .modify(LaneTx::OVERRIDE::SET + LaneTx::PI_RESSEL.val(0x10) + LaneTx::SWING.val(0));
            io.control().modify(LaneIo::GEN3_GAIN.val(3));
        }
        for i in 0..8 {
            let b = p.bundle().get(i).expect("bundle index 0..8");
            b.spare().modify(
                BundleSpare::SPARE30::CLEAR
                    + BundleSpare::GEN3DFEIDACPD.val(3)
                    + BundleSpare::GEN2DFEIDACPD.val(2)
                    + BundleSpare::GEN3DFELSBSEL.val(0)
                    + BundleSpare::GEN3DFESUM_MFC.val(0)
                    + BundleSpare::GEN3DFESUMADDMFC.val(0)
                    + BundleSpare::GEN2DFESUMADDMFC.val(0),
            );
        }
        for f in 0..3 {
            if !self.port(f).is_present() {
                continue;
            }
            self.port_regs(f).eq_config().modify(
                PegEqConfig::EXTEIEOS::SET
                    + PegEqConfig::FIELD20.val(0x14)
                    + PegEqConfig::FIELD26.val(0x3e),
            );
        }
        for (i, value) in [
            0x3201_2b00,
            0x003b_000c,
            0x00f8_02b4,
            0x3428_0d88,
            0x0936_9200,
            0x00c8_c26c,
        ]
        .into_iter()
        .enumerate()
        {
            p.recipe_dc0().get(i).expect("recipe index 0..6").set(value);
        }
        p.recipe_ddc().set(0x0001_6a00);
        if cpu.package == Package::DesktopHalo {
            let staged: Msr<SaMsrio::Register> = Msr::new(0x791);
            for (offset, value) in [(0, 0x02048000u64), (0x10, 0x01805576), (4, 0x0004000a)] {
                for b in 0..8u64 {
                    msrs.reg(staged)
                        .set(((0x200 + offset + b * 0x20) << 32) | value);
                }
            }
        }
    }
    fn active(&self, root: Root) -> bool {
        !self
            .port_regs(root.function)
            .vc0_status()
            .is_set(VcStatus::PENDING)
    }
    fn presence(&self, f: u8) -> bool {
        self.port_regs(f)
            .slot_status()
            .is_set(PegSlotStatus::PRESENCE_DETECT)
    }
    fn width(&self, root: Root) -> u8 {
        self.port_regs(root.function)
            .link_status()
            .read(LinkStatus::WIDTH) as u8
    }
    fn target(&self, root: Root, speed: u8) {
        self.port_regs(root.function)
            .link_control2()
            .modify(LinkControl2::SPEED.val(u16::from(speed)));
    }
    fn retrain(&self, root: Root) {
        self.port_regs(root.function)
            .link_control()
            .modify(PegLinkControl::RETRAIN::SET);
    }
    fn bounce(&self, root: Root, delay: &mut impl DelayNs) {
        let ctl = self.port_regs(root.function).link_control();
        ctl.modify(PegLinkControl::LINK_DISABLE::SET);
        delay.delay_us(1);
        ctl.modify(PegLinkControl::LINK_DISABLE::CLEAR);
        delay.delay_us(1);
    }
    fn wait_active(
        &self,
        roots: &[Root],
        enabled: [bool; 3],
        force: bool,
        budget: u16,
        delay: &mut impl DelayNs,
    ) {
        let _ = poll_tries(delay, u32::from(budget), 1000, || {
            roots
                .iter()
                .all(|r| {
                    (!force && !enabled[r.function as usize])
                        || (self.active(*r)
                            && !self
                                .port_regs(r.function)
                                .link_status()
                                .is_set(LinkStatus::TRAINING))
                })
                .then_some(())
        });
        // Recovery must still run. Final mandatory active checks are fatal.
    }
    fn wait_l0(&self, root: Root, budget: u16, delay: &mut impl DelayNs) -> Result<(), Error> {
        let d = self.port_regs(root.function);
        let mut eq = root.ep_speed < 3;
        poll_tries(delay, u32::from(budget), 1000, || {
            if !eq {
                eq = d.link_status2().is_set(PegLinkStatus2::EQ_COMPLETE);
            }
            // A stale L0/EC sample before acceptance of RETRAIN is not
            // completion. Observe the actual self-clearing request and LT.
            (eq && !d.link_control().is_set(PegLinkControl::RETRAIN)
                && !d.link_status().is_set(LinkStatus::TRAINING)
                && d.ltssm().matches_all(PegLtssm::STATE::L0))
            .then_some(())
        })
        .ok_or(if eq {
            Error::LinkTimeout(root.function)
        } else {
            Error::EqualizationTimeout(root.function)
        })
    }
    fn failing(&self, roots: &[Root], policy: Policy, degraded: bool) -> u8 {
        let mut mask = 0;
        for r in roots {
            if if degraded {
                r.present && self.width(*r) < r.max_width
            } else {
                !self.active(*r)
                    && self.presence(r.function)
                    && policy.devices.peg[r.function as usize]
            } {
                mask |= 1 << r.function;
            }
        }
        mask
    }
    fn icomp(&self, root: Root, disable: bool) {
        let mask = root.bundles(0, root.width);
        let p = self.port_regs(0);
        for b in 0..8 {
            if mask & (1 << b) != 0 {
                p.icomp()
                    .get(b)
                    .expect("icomp bundle 0..8")
                    .control()
                    .modify(PegIcomp::DISABLE.val(u32::from(disable)));
            }
        }
    }
    fn icomp_check(
        &self,
        roots: &[Root],
        policy: Policy,
        degraded: bool,
        delay: &mut impl DelayNs,
    ) {
        let mask = self.failing(roots, policy, degraded);
        if mask == 0 {
            return;
        }
        for r in roots {
            if mask & (1 << r.function) != 0 {
                self.icomp(*r, false);
                self.bounce(*r, delay);
            }
        }
        self.wait_active(roots, policy.devices.peg, true, policy.poll_ms, delay);
        let mask = self.failing(roots, policy, degraded);
        for r in roots {
            if mask & (1 << r.function) != 0 {
                self.icomp(*r, true);
                self.bounce(*r, delay);
            }
        }
    }
    fn endpoint(&self, root: &mut Root, policy: Policy) -> Result<(), Error> {
        root.present = self.active(*root) && policy.devices.peg[root.function as usize];
        if !root.present {
            return Ok(());
        }
        let d = self.port_regs(root.function);
        let saved = d.buses().get();
        if saved & 0x00ffff00 != 0 {
            return Err(Error::BusInUse);
        }
        d.buses().set((saved & 0xff0000ff) | 0x00010100);
        let ep = self.dev(1, 0, 0)?;
        ep.write16(0, 0);
        let result = (|| {
            // Keep every link within the range where the Link Capabilities
            // dword at +0x0c fits in conventional configuration space.
            let cap = ep
                .try_find_capability(fstart_pci::PCI_CAP_ID_PCIE, 0xf0)
                .map_err(|_| Error::CapabilityChain)?;
            let (speed, width) = if let Some(cap) = cap {
                let l = ep.read32(cap + 0xc);
                ((l & 0xf) as u8, ((l >> 4) & 0x3f) as u8)
            } else {
                let l = d.link_status().extract();
                (
                    l.read(LinkStatus::SPEED) as u8,
                    l.read(LinkStatus::WIDTH) as u8,
                )
            };
            if !(1..=3).contains(&speed) || width == 0 || width > 16 {
                return Err(Error::InvalidEndpoint);
            }
            root.ep_speed = speed;
            root.ep_width = width;
            root.max_width = root.width.min(width);
            Ok(())
        })();
        d.buses().set(saved);
        result
    }
    fn power_bundles(&self, mask: u8) {
        let p = self.port_regs(0);
        for b in 0..8 {
            if mask & (1 << b) != 0 {
                p.bundle()
                    .get(b)
                    .expect("bundle index 0..8")
                    .spare()
                    .modify(BundleSpare::POWER_DOWN::SET);
            }
        }
    }
    fn power_all(&self, f: u8) {
        let p = self.port_regs(0);
        let strap = p.strap().read(PegStrap::BIFURCATION);
        let rev = p.lane_reversal().is_set(PegLaneReversal::REVERSED);
        let range = match f {
            0 if strap == 3 => Some((0, 7)),
            0 => Some(if rev { (4, 7) } else { (0, 3) }),
            1 if strap == 2 => Some(if rev { (0, 3) } else { (4, 7) }),
            1 if strap == 0 => Some(if rev { (2, 3) } else { (4, 5) }),
            2 if strap == 0 => Some(if rev { (0, 1) } else { (6, 7) }),
            _ => None,
        };
        if let Some((start, end)) = range {
            let mut mask = 0;
            for b in start..=end {
                mask |= 1 << b;
            }
            self.power_bundles(mask);
        }
    }
    fn disable(
        &self,
        mut mask: u8,
        cpu: Cpu,
        policy: Policy,
        delay: &mut impl DelayNs,
    ) -> Result<(), Error> {
        let keep0 = mask & 6 != 6 && mask & 1 != 0;
        if mask & 6 != 6 {
            mask &= !1;
        }
        for f in (0..3u8).rev() {
            if !self.port(f).is_present() || (mask & (1 << f) == 0 && !(f == 0 && keep0)) {
                continue;
            }
            let d = self.port_regs(f);
            d.peg_d20().modify(PegD20::DISABLE::SET);
            d.link_control().modify(PegLinkControl::LINK_DISABLE::SET);
            poll_tries(delay, u32::from(policy.disable_polls), 100, || {
                let state = (self.port_regs(0).disable_status().get() >> (8 * f)) & 0x3f;
                matches!(state, 0 | 2).then_some(())
            })
            .ok_or(Error::DisableTimeout(f))?;
            d.peg_c20().modify(PegC20::DISABLE_BITS.val(3));
            self.power_all(f);
            if mask & (1 << f) != 0 {
                let sa = self.sa()?;
                let r = unsafe { sa.register::<u8, ()>(DEVEN) };
                r.set(r.get() & !(8 >> f));
            }
        }
        if mask == 7 && cpu.package == Package::DesktopHalo {
            let r = self.mch.bios_reset_complete();
            r.set(r.get() | 8);
        }
        Ok(())
    }
    fn credits(&self, mask: u8) {
        let table = if mask & 4 == 0 {
            &[
                0x08241251, 0x08241251, 0x0220a412, 0x10, 0x6d6, 0x00339dc7, 0x00301080,
                0x00339dc7, 0x00601080, 0x041c7388, 0x200, 0x4100, 0x48a,
            ]
        } else if mask & 2 == 0 {
            &[
                0x08241051, 0x08241051, 0x02208412, 0x10, 0x758, 0x003039c8, 0x00301080,
                0x003039c7, 0x00601080, 0x0400e388, 0x200, 0x4100, 0x48a,
            ]
        } else {
            return;
        };
        for (i, &v) in table[..8].iter().enumerate() {
            self.mch.peg_credit0().at(i).set(v);
        }
        for (i, &v) in table[8..12].iter().enumerate() {
            self.mch.peg_credit1().at(i).set(v);
        }
        self.mch.peg_credit2().set(table[12]);
    }
    pub(crate) fn validate_visible_ports(&self, policy: Policy) -> Result<(), Error> {
        if !self.port(0).is_present() {
            return Ok(());
        }
        let (roots, count) = self.roots()?;
        for root in &roots[..count] {
            let p = self.port_regs(root.function);
            let speed = p.link_cap().read(PegLinkCap::MAX_SPEED);
            if !(1..=3).contains(&speed)
                || policy.max_width[root.function as usize]
                    .lanes()
                    .is_some_and(|w| w > root.width)
                || p.buses().get() & 0x00ffff00 != 0
            {
                return Err(Error::BadPolicy);
            }
        }
        Ok(())
    }
    /// Actual native PEG flow. All mandatory present-card failures are fatal,
    /// even where native merely logged or ignored a timed-out wait.
    #[expect(
        clippy::too_many_arguments,
        reason = "the DMI link, policies and services PEG init uses"
    )]
    pub fn init(
        &self,
        dmi: &sa_dmi::Dmi<'_>,
        cpu: Cpu,
        mode: MemoryBootMode,
        dmi_policy: sa_dmi::Policy,
        policy: Policy,
        msrs: &impl MsrAccess,
        delay: &mut impl DelayNs,
    ) -> Result<Outcome, Error> {
        policy.validate()?;
        self.validate(dmi, cpu, mode, dmi_policy)?;
        if cpu.package != Package::DesktopHalo || self.sa()?.device_id() & 6 == 4 {
            return Err(Error::BadPolicy);
        }
        self.validate_visible_ports(policy)?;
        let sa = self.sa()?;
        let ggc = unsafe { sa.register::<u16, GraphicsControl::Register>(GGC) };
        ggc.modify(GraphicsControl::VGA_DISABLE::SET);
        let deven = unsafe { sa.register::<u32, ()>(DEVEN) };
        deven.set(deven.get() | policy.devices.deven());
        let mut outcome = Outcome {
            controller_present: self.port(0).is_present(),
            links: core::array::from_fn(|f| Link {
                function: f as u8,
                ..Link::default()
            }),
            disabled: 7,
        };
        if !outcome.controller_present {
            return Ok(outcome);
        }
        // DEVEN can reveal previously hidden controllers. Discover again only
        // after the actual source enable, never turn hidden into an absent gate.
        let (mut roots, count) = self.roots()?;
        self.validate_visible_ports(policy)?;
        let p0 = self.port_regs(0);
        p0.peg_490().modify(Peg490::BIT28::CLEAR);
        for i in 0..8 {
            p0.bundle()
                .get(i)
                .expect("bundle index 0..8")
                .cfg5()
                .modify(PegBundle5::BITS2_3.val(0));
        }
        for root in &roots[..count] {
            let d = self.port(root.function);
            let regs = self.port_regs(root.function);
            regs.width_control().modify(PegWidthControl::MASK.val(0x1f));
            for off in [0x308, 0x314, 0x32c, 0x330] {
                d.write32(off, d.read32(off));
            }
            regs.peg_cd4().modify(PegCd4::FIELD24.val(0x40));
            regs.peg_208().modify(Peg208::FIELD30.val(1));
        }
        self.recipe(cpu, msrs);
        let gen3 = sa.read32(0xe8) & (1 << 20) == 0;
        for root in &roots[..count] {
            let regs = self.port_regs(root.function);
            if gen3 {
                for b in 0..usize::from(root.width / 2) {
                    regs.eq_preset()
                        .get(b)
                        .expect("eq preset in bounds")
                        .modify(
                            EqPreset::RP0.val(7)
                                + EqPreset::EP0.val(7)
                                + EqPreset::HINT0.val(2)
                                + EqPreset::RP1.val(7)
                                + EqPreset::EP1.val(7)
                                + EqPreset::HINT1.val(2),
                        );
                }
            }
            let speed = regs
                .link_cap()
                .read(PegLinkCap::MAX_SPEED)
                .min(if gen3 { 3 } else { 2 }) as u8;
            // Preserve native's unusual clear-mask semantics exactly: low ten
            // LCAP bits are ORed, high bits cleared in the write-once write.
            regs.link_cap().set(
                (regs.link_cap().get() & 0x3ff) | (u32::from(root.width) << 4) | u32::from(speed),
            );
            self.target(*root, speed);
        }
        let icomp = self.dev(0, 2, 0)?.device_id() == 0x191b;
        if icomp {
            for root in &roots[..count] {
                self.icomp(*root, true);
            }
        }
        for f in 0..3 {
            if policy.devices.peg[f as usize] && self.port(f).is_present() {
                self.port_regs(f).peg_c24().modify(PegC24::BIT16::CLEAR);
            }
        }
        self.wait_active(
            &roots[..count],
            policy.devices.peg,
            false,
            policy.poll_ms,
            delay,
        );
        if icomp {
            self.icomp_check(&roots[..count], policy, false, delay);
        }
        let mask = self.failing(&roots[..count], policy, false);
        if mask != 0 {
            for root in &roots[..count] {
                if mask & (1 << root.function) != 0 {
                    let regs = self.port_regs(root.function);
                    regs.link_control()
                        .modify(PegLinkControl::LINK_DISABLE::SET);
                    delay.delay_us(1);
                    regs.cfg5().modify(PegCfg5::BIT9::SET);
                    regs.link_control()
                        .modify(PegLinkControl::LINK_DISABLE::CLEAR);
                    delay.delay_us(1);
                }
            }
            self.wait_active(
                &roots[..count],
                policy.devices.peg,
                true,
                policy.poll_ms,
                delay,
            );
            for root in &roots[..count] {
                if mask & (1 << root.function) != 0 {
                    self.retrain(*root);
                }
            }
            self.wait_active(
                &roots[..count],
                policy.devices.peg,
                true,
                policy.poll_ms,
                delay,
            );
        }
        for root in &roots[..count] {
            if policy.devices.peg[root.function as usize]
                && self.presence(root.function)
                && !self.active(*root)
            {
                return Err(Error::LinkTimeout(root.function));
            }
        }
        for root in &mut roots[..count] {
            self.endpoint(root, policy)?;
            outcome.links[root.function as usize].state =
                if !policy.devices.peg[root.function as usize] {
                    PortState::Disabled
                } else if root.present {
                    PortState::Active
                } else {
                    PortState::Empty
                };
        }
        if icomp {
            self.icomp_check(&roots[..count], policy, true, delay);
        }
        for root in &roots[..count] {
            self.port_regs(root.function)
                .eq_config()
                .modify(PegEqConfig::PHASE2_BYPASS::CLEAR);
        }
        for root in &roots[..count] {
            if root.present {
                self.target(*root, 1);
                self.retrain(*root);
            }
        }
        for root in &roots[..count] {
            if root.present {
                self.wait_l0(*root, policy.poll_ms, delay)?;
            }
        }
        for root in &roots[..count] {
            if root.present {
                self.port_regs(root.function)
                    .peg_d98()
                    .modify(PegD98::ENABLE::SET);
                self.target(*root, 3);
                self.retrain(*root);
            }
        }
        for root in &roots[..count] {
            if root.present {
                self.wait_l0(*root, policy.poll_ms, delay)?;
            }
        }
        let mut disabled = 7;
        for root in &mut roots[..count] {
            let regs = self.port_regs(root.function);
            let max_width = policy.max_width[root.function as usize];
            if root.present
                && let Some(requested) = max_width.lanes()
                && self.width(*root) != requested
            {
                regs.width_control()
                    .modify(PegWidthControl::MASK.val(2 * u32::from(requested) - 1));
                self.bounce(*root, delay);
                self.wait_l0(*root, policy.poll_ms, delay)?;
            }
            if root.present {
                disabled &= !(1 << root.function);
                regs.nfts().modify(Nfts::COUNTS.val(0x2020));
                regs.cfg4().modify(PegCfg4::BIT29::SET);
                regs.peg_d2c().modify(PegD2c::BIT31::SET);
                if self.active(*root) {
                    self.retrain(*root);
                    poll_tries(delay, u32::from(policy.poll_ms), 1000, || {
                        regs.link_status()
                            .is_set(LinkStatus::TRAINING)
                            .then_some(())
                    })
                    .ok_or(Error::LinkTimeout(root.function))?;
                }
            }
            if root.present && root.max_width != 0 {
                let width = (root.max_width + 1) & !1;
                if width < root.width {
                    self.power_bundles(root.bundles(width, root.width));
                }
            }
        }
        for (f, enabled) in policy.devices.peg.iter().enumerate() {
            if !enabled {
                disabled |= 1 << f;
            }
        }
        self.disable(disabled, cpu, policy, delay)?;
        for root in &roots[..count] {
            if disabled & (1 << root.function) != 0 {
                continue;
            }
            self.wait_active(
                core::slice::from_ref(root),
                policy.devices.peg,
                true,
                policy.poll_ms,
                delay,
            );
            let status = self.port_regs(root.function).link_status().extract();
            if !self.active(*root) || status.is_set(LinkStatus::TRAINING) {
                return Err(Error::LinkTimeout(root.function));
            }
            let speed = status.read(LinkStatus::SPEED) as u8;
            let width = status.read(LinkStatus::WIDTH) as u8;
            let wanted = policy.max_width[root.function as usize]
                .lanes()
                .map_or(root.max_width, |w| w.min(root.max_width));
            if width != wanted
                || width > root.width
                || !(1..=3).contains(&speed)
                || speed
                    != root
                        .ep_speed
                        .min(root.max_speed)
                        .min(if gen3 { 3 } else { 2 })
            {
                return Err(Error::Degraded(root.function));
            }
            outcome.links[root.function as usize] = Link {
                function: root.function,
                state: PortState::Active,
                speed,
                width,
                endpoint_speed: root.ep_speed,
                endpoint_width: root.ep_width,
            };
        }
        self.credits(disabled);
        if cpu.package == Package::DesktopHalo {
            for f in 0..3 {
                if self.port(f).is_present() {
                    self.port_regs(f)
                        .peg_d2c()
                        .modify(PegD2c::CLOCK_GATE.val(0));
                }
            }
            dmi.gate_peg_spine_clock();
        }
        outcome.disabled = disabled;
        Ok(outcome)
    }
}
