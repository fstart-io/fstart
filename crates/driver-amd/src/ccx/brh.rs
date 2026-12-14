// SPDX-License-Identifier: MIT OR Apache-2.0
//! Zen 5 thread launch and per-thread init on the Breithorn I/O die
//! (MSI S4056 V241: `AmdSocSp5BrhPei` release `0x75d353a8`,
//! `AmdSocSp5BrhPei` logical IDs `0x75d3f888`/`0x75d3f898`,
//! `AmdCcxZen5Pei` reset tables `0x75cf1c84`/`0x75cf1410`/`0x75cf1408`).
use fstart_arch::x86::cpu::msr::{APIC_BASE, ApicBase, MsrAccess};
use fstart_arch::x86::mp::CpuIdentity;
use tock_registers::interfaces::{ReadWriteable, Readable};

use super::logical::{Id, LogicalId};
use super::microcode::{Load, Patch};
use super::msr::{CSTATE_BASE_ADDR, CSTATE_CONFIG, CstateBaseAddr, CstateConfig, TW_CFG, TwCfg};
use super::table::PlatformFlags;
use super::thread_launch::{self, ThreadEnable};
use super::topology::Scope;
use super::{mca, pm, table, tables};
use crate::{
    apob::brh::CoreMap,
    smn::{SmnAccess, SmnReg},
};

pub use super::thread_launch::{Launch, LaunchError};

/// Logical CPU families of the MSI S4056 V241 `AmdSocSp5BrhPei` translation
/// table (`0x75d3f888` Zen 5, `0x75d3f898` Zen 5c).
pub mod logical {
    /// Family 1Ah Models 00h-0Fh (Turin Zen 5).
    pub const ZEN5: u32 = 0x8_0000;
    /// Family 1Ah Models 10h-1Fh (Turin Dense Zen 5c).
    pub const ZEN5C: u32 = 0x20_0000;
}

/// Decode a Family 1Ah Turin CPUID signature (`EAX` of leaf 1) into the
/// logical ID used by [`tables::brh::RECORDS`] (`AmdSocSp5BrhPei`
/// `0x75d3f888`/`0x75d3f898`). Unlisted steppings within a Turin model range
/// map to the newest row in that family, matching AGESA.
pub const fn logical_id(signature: u32) -> Option<LogicalId> {
    let base_family = (signature >> 8) & 0xf;
    let ext_family = (signature >> 20) & 0xff;
    let family = if base_family == 0xf {
        base_family + ext_family
    } else {
        base_family
    };
    if family != 0x1a {
        return None;
    }
    let model = ((signature >> 4) & 0xf) | (((signature >> 16) & 0xf) << 4);
    let stepping = signature & 0xf;
    let (cpu_family, revision) = match model {
        0x00..=0x0f => {
            let rev = match (model, stepping) {
                (0x00, 0) => 0x1,
                (0x01, 0) => 0x4,
                (0x01, 1) => 0x8,
                (0x02, 0) => 0x10,
                (0x02, 1) => 0x20,
                (0x08, 0) => 0x100,
                // V241 FUN_75d3cfa8 maps unlisted steppings to the newest row.
                _ => 0x100,
            };
            (logical::ZEN5, rev)
        }
        0x10..=0x1f => {
            let rev = match (model, stepping) {
                (0x10, 0) => 0x1,
                (0x11, 0) => 0x4,
                (0x11, 1) => 0x8,
                _ => 0x8,
            };
            (logical::ZEN5C, rev)
        }
        _ => return None,
    };
    Some(LogicalId {
        cpu: Id {
            family: cpu_family,
            revision,
        },
        core: None,
        model: Some(model as u8),
    })
}

/// Per-thread policy for [`thread_init`] on Turin (`Brh`).
pub struct Threads {
    pub name: super::brand::Name,
    pub logical_id: LogicalId,
    pub layout: ApicLayout,
    pub patch: Patch<'static>,
    /// C-state I/O base (`PMBASE + 0x13`, i.e. `0x413` or `0x813`).
    pub cstate_io_base: u16,
    /// Enable CC6 in `CSTATE_CONFIG`.
    pub cc6: bool,
}

/// The executing Turin thread's topology coordinates for table-scope filtering.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Thread {
    pub apic_id: u32,
    pub layout: ApicLayout,
    pub bsp: bool,
}

impl Thread {
    /// Read the executing thread's x2APIC ID (`CPUID Fn8000_001E_EAX`) and
    /// `APIC_BASE.BSP`.
    pub fn current(cpu: &(impl MsrAccess + ?Sized), layout: ApicLayout) -> Self {
        Self {
            apic_id: fstart_arch::x86::cpuid(0x8000_001e).0,
            layout,
            bsp: cpu.reg(APIC_BASE).is_set(ApicBase::BSP),
        }
    }

    /// Table-engine scope predicate using CPUID `8000_0026h` shifts.
    pub const fn in_scope(&self, scope: Scope) -> bool {
        let shift = match scope {
            Scope::Thread => return true,
            Scope::Bsp => return self.bsp,
            Scope::Core => self.layout.core,
            Scope::Complex => self.layout.complex,
            Scope::Die => self.layout.ccd,
            Scope::Socket => self.layout.socket,
        };
        let mask = (1u32 << shift) - 1;
        self.apic_id & mask == 0
    }

    /// First thread of its core.
    pub const fn primary(&self) -> bool {
        self.in_scope(Scope::Core)
    }
}

/// Apply the S4056 V241 Zen 5 per-thread MSR sequence (reset table,
/// `TW_CFG.CombineCr0Cd`, WDT disarm, MCAX bank config, NBIO sideband AER +
/// CS-v2 masks, C-states). Separated from microcode loading so it is
/// host-testable.
pub fn init_msrs<M: MsrAccess + ?Sized>(
    cpu: &M,
    id: &LogicalId,
    thread: &Thread,
    cstate_io_base: u16,
    cc6: bool,
) {
    table::apply_scoped(
        cpu,
        tables::brh::RECORDS,
        |scope| thread.in_scope(scope),
        id,
        PlatformFlags(0),
    );
    cpu.reg(TW_CFG).modify(TwCfg::COMBINE_CR0_CD::SET);
    if thread.primary() {
        pm::init_wdt(cpu, None, None);
        let cc6 = u64::from(cc6);
        cpu.reg(CSTATE_CONFIG).modify(
            CstateConfig::CCR0_CC1DFSID.val(8)
                + CstateConfig::CCR1_CC1DFSID.val(8)
                + CstateConfig::CCR2_CC1DFSID.val(8)
                + CstateConfig::CCR0_CC6EN.val(cc6)
                + CstateConfig::CCR1_CC6EN.val(cc6)
                + CstateConfig::CCR2_CC6EN.val(cc6),
        );
    }
    cpu.reg(CSTATE_BASE_ADDR)
        .modify(CstateBaseAddr::CSTATE_ADDR.val(cstate_io_base.into()));
    mca::configure_banks(cpu);
    // The OS owns AER (the platform's `_OSC`): NBIO PCIe sideband errors are
    // not machine checks as well. Also apply the donor CS-v2 mask.
    mca::mask_by_ip(cpu, &[mca::NBIO_PCIE_SIDEBAND, mca::CS_V2]);
}

/// Per-thread Zen 5 init callback for [`super::mp::Fam17hCpu`]: apply the
/// matched microcode patch, then run the S4056 V241 per-thread MSR sequence
/// ([`init_msrs`]).
pub fn thread_init(threads: &Threads, msr: &impl MsrAccess) -> bool {
    let thread = Thread::current(msr, threads.layout);
    if thread.primary() {
        let load = Load {
            record_for_s3: thread.bsp,
            ..Load::default()
        };
        // SAFETY: verified immutable buffer; loader validates address and
        // signature on each core; SMT peers enter serially.
        if unsafe {
            threads.patch.apply(
                msr,
                threads.patch.bytes().as_ptr() as u64,
                CpuIdentity::current().signature,
                load,
            )
        }
        .is_err()
        {
            return false;
        }
    }
    super::brand::write(msr, &threads.name);
    init_msrs(
        msr,
        &threads.logical_id,
        &thread,
        threads.cstate_io_base,
        threads.cc6,
    );
    true
}

/// CCD SMN register (32 bits): 203c0020h OR physical CCD index in bits 26:23.
pub const fn thread_enable(ccd: u8) -> Option<SmnReg<ThreadEnable::Register>> {
    if ccd < 16 {
        Some(SmnReg::new(0x203c_0020 | ((ccd as u32) << 23)))
    } else {
        None
    }
}

/// The one complex occupies the entire word. The BSP's SMT width sets the
/// bit spacing; the output is bounded by the board's AP capacity.
pub fn launch_order<const N: usize>(
    map: &CoreMap,
) -> Result<heapless::Vec<Launch, N>, LaunchError> {
    thread_launch::order(map, 32)
}

/// Every AP of one socket's `map` in release order. Set `skip_bsp` on
/// socket 0 and `false` on peer sockets.
pub fn launch_order_socket<const N: usize>(
    map: &CoreMap,
    skip_bsp: bool,
) -> Result<heapless::Vec<Launch, N>, LaunchError> {
    thread_launch::order_socket(map, 32, skip_bsp)
}

/// CPUID topology widths for the one-socket, one-complex-per-CCD path.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ApicLayout {
    core: u8,
    complex: u8,
    ccd: u8,
    socket: u8,
}

impl ApicLayout {
    /// CPUID 80000026h levels 1–4 and the SMT shift from CPUID Bh:0.
    /// CalcLocalApicBrh (openSIL) and V241 AmdCcxZen5Dxe 7214h.
    pub fn decode(leaves: [(u32, u32); 4], smt_shift: u8) -> Option<Self> {
        let mut shifts = [None; 4];
        for (eax, ecx) in leaves {
            let index = usize::try_from((ecx >> 8 & 0xff).checked_sub(1)?).ok()?;
            let entry = shifts.get_mut(index)?;
            if entry.replace((eax & 31) as u8).is_some() {
                return None;
            }
        }
        let [Some(core), Some(complex), Some(ccd), Some(socket)] = shifts else {
            return None;
        };
        (smt_shift <= 1
            && core == smt_shift
            && core < ccd
            && ccd < socket
            && core <= complex
            && complex <= ccd)
            .then_some(Self {
                core,
                complex,
                ccd,
                socket,
            })
    }

    /// Bit position of the socket field in an x2APIC ID.
    pub const fn socket_shift(self) -> u8 {
        self.socket
    }

    /// Expected IDs in release order for socket 0.
    pub fn expected<const N: usize>(self, map: &CoreMap) -> Option<heapless::Vec<u32, N>> {
        self.expected_for_socket(0, map)
    }

    /// Expected IDs in release order for `socket`. Reject APOB/CPUID width
    /// disagreement instead of permitting one logical field to spill into
    /// the next.
    pub fn expected_for_socket<const N: usize>(
        self,
        socket: u8,
        map: &CoreMap,
    ) -> Option<heapless::Vec<u32, N>> {
        let mut ids = heapless::Vec::new();
        let socket_bits = u32::from(socket) << self.socket;
        for (ccd, ccx, core) in map.cores() {
            if ccx.logical != 0
                || !core.threads[0]
                || core.threads[1] != (self.core == 1)
                || u32::from(core.logical) >= 1 << (self.ccd - self.core)
                || u32::from(ccd.logical) >= 1 << (self.socket - self.ccd)
            {
                return None;
            }
            let id = socket_bits
                | (u32::from(ccd.logical) << self.ccd)
                | (u32::from(core.logical) << self.core);
            ids.push(id).ok()?;
            if self.core != 0 {
                ids.push(id | 1).ok()?;
            }
        }
        (ids.first() == Some(&socket_bits)).then_some(ids)
    }
}

/// The caller must arm the AP entry and rendezvous before starting a thread.
pub fn release(smn: &impl SmnAccess, ap: Launch) -> bool {
    thread_enable(ap.ccd).is_some_and(|address| thread_launch::release(smn, address, ap.bit))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        apob::{Apob, brh, build::Builder},
        psp::Variant,
    };

    const STRIDE: usize = 0x32;
    fn topology() -> [u8; 16 * STRIDE] {
        let mut body = [0xff; 16 * STRIDE];
        // Twelve fully populated logical CCDs, with sparse physical IDs.
        for (c, physical) in [9, 12, 2, 3, 4, 5, 6, 7, 8, 10, 14, 15]
            .into_iter()
            .enumerate()
        {
            let offset = c * STRIDE;
            body[offset] = physical;
            body[offset + 1] = 0;
            for k in 0..16 {
                let at = offset + 2 + k * 3;
                body[at..at + 3].copy_from_slice(&[15 - k as u8, 1, 1]);
            }
        }
        body
    }

    fn parse(body: &[u8]) -> Result<CoreMap, crate::apob::ApobError> {
        let bytes = Builder::new(5).entry(3, 3, 0, body).build();
        brh::core_map(&Apob::new(&bytes, Variant::Gn)?, 0)
    }

    #[test]
    fn dense_cpu_preserves_slot_order_and_uses_physical_ccd_for_smn() {
        let map = parse(&topology()).unwrap();
        assert_eq!(map.threads(), 384);
        let aps = launch_order::<383>(&map).unwrap();
        assert_eq!(aps.len(), 383);
        assert_eq!(aps[0], Launch { ccd: 9, bit: 1 });
        assert_eq!(aps[30], Launch { ccd: 9, bit: 31 });
        assert_eq!(aps[31], Launch { ccd: 12, bit: 0 });
        assert_eq!(aps[382], Launch { ccd: 15, bit: 31 });
        assert_eq!(thread_enable(15).unwrap().address(), 0x27bc_0020);
        assert!(thread_enable(16).is_none());
        assert_eq!(launch_order::<382>(&map), Err(LaunchError::Capacity));
        let leaves = [(1, 0x100), (5, 0x200), (5, 0x300), (9, 0x400)];
        let layout = ApicLayout::decode(leaves, 1).unwrap();
        let ids = layout.expected::<384>(&map).unwrap();
        assert!(ids.iter().copied().eq(0..384));
        assert!(layout.expected::<383>(&map).is_none());
        assert!(ApicLayout::decode(leaves, 0).is_none());
        let narrow =
            ApicLayout::decode([(1, 0x100), (4, 0x200), (4, 0x300), (9, 0x400)], 1).unwrap();
        assert!(narrow.expected::<384>(&map).is_none());
    }

    #[test]
    fn refuses_truncation_logical_holes_and_duplicate_physical_ids() {
        let body = topology();
        assert!(parse(&body[..body.len() - 1]).is_err());
        for (at, value) in [(STRIDE, 9), (STRIDE, 0xff), (2 + 3, 15), (3, 0)] {
            let mut invalid = body;
            invalid[at] = value;
            assert!(parse(&invalid).is_err());
        }
    }

    #[test]
    fn logical_id_and_reset_table_match_s4056_v241() {
        use fstart_arch::x86::cpu::msr::testing::MsrSpace;

        let zen5 = logical_id(0x00b0_0f21).unwrap();
        assert_eq!((zen5.cpu.family, zen5.cpu.revision), (logical::ZEN5, 0x20));
        // Unlisted Zen 5 stepping maps to the newest row (0x100).
        let unlisted = logical_id(0x00b0_0f99).unwrap();
        assert_eq!(
            (unlisted.cpu.family, unlisted.cpu.revision),
            (logical::ZEN5, 0x100)
        );
        let zen5c = logical_id(0x00b1_0f11).unwrap();
        assert_eq!(
            (zen5c.cpu.family, zen5c.cpu.revision),
            (logical::ZEN5C, 0x8)
        );
        assert!(logical_id(0x00a1_0f11).is_none());

        let layout =
            ApicLayout::decode([(1, 0x100), (4, 0x200), (4, 0x300), (8, 0x400)], 1).unwrap();
        let bsp = Thread {
            apic_id: 0,
            layout,
            bsp: true,
        };
        assert!(bsp.in_scope(Scope::Complex));
        assert!(
            !Thread {
                apic_id: 2,
                layout,
                bsp: false,
            }
            .in_scope(Scope::Complex)
        );

        // 2 MCA banks: bank 0 is NBIO (HWID 0x18, type 0), bank 1 is CS v2 (0x2e, type 2).
        let cpu = MsrSpace::new([
            (0x179, 2),                           // MCG_CAP: 2 banks
            (0xc000_2004, 0b110), // bank 0 MCA_CONFIG: transparent + deferred supported
            (0xc000_2005, 0x0018_0000_0000), // bank 0 MCA_IPID: NBIO (0x18, type 0)
            (0xc000_2014, 0b100), // bank 1 MCA_CONFIG: deferred supported
            (0xc000_2015, 0x0002_002e_0000_0000), // bank 1 MCA_IPID: CS v2 (0x2e, type 2)
            (0xc001_0402, 0xff),  // MCA_CTL_MASK_L2: bit 3 cleared for Zen 5
            (CSTATE_CONFIG.index(), 0xaa00_0000_0000_0000),
            (CSTATE_BASE_ADDR.index(), 0x5500_0000_0000_0000),
        ]);
        init_msrs(&cpu, &zen5, &bsp, 0x813, true);
        let regs = cpu.into_inner();
        // HWCR: EffFreqReadOnlyLock | RsmSpCycDis | SmiSpCycDis
        assert_eq!(regs.get(0xc001_0015) & 0x800_6000, 0x800_6000);
        // MCA_CTL_MASK_LS: bits 25, 10, 9
        assert_eq!(regs.get(0xc001_0400) & 0x200_0600, 0x200_0600);
        // MCA_CTL_MASK_L2: bit 3 set unconditionally then cleared by Zen 5 guard 0x80000/0x13d
        assert_eq!(regs.get(0xc001_0402), 0xf7);
        // TW_CFG.CombineCr0Cd
        assert!(TwCfg::COMBINE_CR0_CD.is_set(regs.get(TW_CFG.index())));
        // C-state base and CC6 config use masked RMW, preserving upper bits.
        assert_eq!(
            regs.get(CSTATE_BASE_ADDR.index()),
            0x5500_0000_0000_0000 | 0x813
        );
        assert_eq!(
            regs.get(CSTATE_CONFIG.index()),
            0xaa00_0000_0000_0000 | pm::cstate_cfg(true)
        );
        // MCAX enabled (bit 32) and deferred logged (bit 34) on both banks
        assert_ne!(regs.get(0xc000_2004) & (1 << 32), 0);
        assert_ne!(regs.get(0xc000_2004) & (1 << 34), 0);
        assert_eq!(regs.get(0xc000_2004) & (1 << 33), 0);
        // NBIO PCIe sideband masked on bank 0, CS v2 bit 1 masked on bank 1.
        assert_ne!(regs.get(0xc001_0400) & (1 << 1), 0);
        assert_ne!(regs.get(0xc001_0401) & (1 << 1), 0);
    }
}
