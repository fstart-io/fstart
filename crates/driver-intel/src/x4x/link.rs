//! The internal links: the egress port to memory, and DMI to the southbridge.
//!
//! The southbridge sets up its side of DMI between [`IntelX4x::start_links`]
//! and [`IntelX4x::finish_links`].

use super::IntelX4x;
use super::regs::{CLKCFG, ClkCfg, FsbClock};
use fstart_core::mmio::{BarReg, MmioReadWrite, MmioWindow};
use fstart_core::services::ServiceError;
use tock_registers::interfaces::{ReadWriteable, Readable, Writeable};
use tock_registers::{register_bitfields, register_structs};

register_bitfields![u8,
    /// Virtual channel resource status (8-bit).
    VcStatus [
        TABLE_LOADING OFFSET(0) NUMBITS(1) [],
        NEGOTIATING OFFSET(1) NUMBITS(1) []
    ]
];

register_bitfields![u32,
    /// Virtual channel resource control (32-bit).
    VcControl [
        TC_MAP OFFSET(0) NUMBITS(8) [],
        LOAD_TABLE OFFSET(16) NUMBITS(1) [],
        ARBITRATION OFFSET(17) NUMBITS(3) [],
        ID OFFSET(24) NUMBITS(3) [],
        ENABLE OFFSET(31) NUMBITS(1) []
    ],
    /// Virtual channel resource capability (32-bit).
    VcCapability [
        MAX_TIME_SLOTS OFFSET(16) NUMBITS(7) []
    ],
    /// Element self description, and link descriptions (32-bit).
    LinkDescription [
        VALID OFFSET(0) NUMBITS(1) [],
        COMPONENT OFFSET(16) NUMBITS(8) [],
        PORT OFFSET(24) NUMBITS(8) []
    ]
];

register_structs! {
    /// Egress port root complex registers (EPBAR).
    Egress {
        (0x000 => _reserved0),
        (0x004 => vc_capability1: MmioReadWrite<u8>),
        (0x005 => _reserved1),
        (0x00c => vc_control: MmioReadWrite<u8>),
        (0x00d => _reserved2),
        (0x014 => vc0_tc_map: MmioReadWrite<u8>),
        (0x015 => _reserved3),
        (0x01c => vc1_capability: MmioReadWrite<u32, VcCapability::Register>),
        (0x020 => vc1_control: MmioReadWrite<u32, VcControl::Register>),
        (0x024 => _reserved4),
        (0x026 => vc1_status: MmioReadWrite<u8, VcStatus::Register>),
        (0x027 => _reserved5),
        (0x028 => vc1_throttle: MmioReadWrite<u32>),
        (0x02c => vc1_isochronous: MmioReadWrite<u32>),
        (0x030 => _reserved6),
        (0x044 => element: MmioReadWrite<u32, LinkDescription::Register>),
        (0x048 => _reserved7),
        (0x050 => link1: MmioReadWrite<u32, LinkDescription::Register>),
        (0x054 => _reserved8),
        (0x058 => link1_address: MmioReadWrite<u32>),
        (0x05c => _reserved9),
        (0x060 => link2: MmioReadWrite<u32, LinkDescription::Register>),
        (0x064 => _reserved10),
        (0x070 => link3: MmioReadWrite<u32, LinkDescription::Register>),
        (0x074 => _reserved11),
        (0x100 => vc1_arbitration: [MmioReadWrite<u32>; 8]),
        (0x120 => @END),
    }
}

const DMI_VC1_CONTROL: BarReg<u32, VcControl::Register> = BarReg::new(0x20);
const DMI_VC1_STATUS: BarReg<u8, VcStatus::Register> = BarReg::new(0x26);
const DMI_ELEMENT: BarReg<u32, LinkDescription::Register> = BarReg::new(0x44);
const DMI_LINK1: BarReg<u32, LinkDescription::Register> = BarReg::new(0x50);
const DMI_LINK2: BarReg<u32, LinkDescription::Register> = BarReg::new(0x60);

fn wait_clear(
    status: &impl Readable<T = u8, R = VcStatus::Register>,
    field: tock_registers::fields::Field<u8, VcStatus::Register>,
) -> Result<(), ServiceError> {
    if fstart_arch::wait_us(10_000, || !status.is_set(field)) {
        Ok(())
    } else {
        fstart_log::error!("x4x: a virtual channel does not come up");
        Err(ServiceError::Timeout)
    }
}

impl IntelX4x {
    fn dmibar(&self) -> MmioWindow {
        // SAFETY: early_init enabled DMIBAR at this 4 KiB base.
        unsafe { MmioWindow::new(self.config.dmibar as usize, 0x1000) }
    }

    /// Set up the egress port, and offer the isochronous channel on DMI.
    pub(super) fn start_links(&self) -> Result<(), ServiceError> {
        self.setup_egress()?;
        self.offer_dmi_channels();
        Ok(())
    }

    fn setup_egress(&self) -> Result<(), ServiceError> {
        // SAFETY: early_init enabled EPBAR at this 4 KiB base.
        let ep = unsafe { &*(self.config.epbar as usize as *const Egress) };
        let mch = self.mchbar();
        ep.vc0_tc_map.set(1);
        ep.vc_capability1.set(1);
        let isochronous = match FsbClock::from_strap(mch.reg(CLKCFG).read(ClkCfg::FSB))? {
            FsbClock::Mt800 => 0x0001_4514,
            FsbClock::Mt1067 => 0x0001_a6db,
            FsbClock::Mt1333 => 0x0002_2861,
        };
        ep.vc1_isochronous.set(isochronous);
        ep.vc1_throttle.set(0x0a0a_0a0a);
        ep.vc_control.set(ep.vc_control.get() & !(7 << 1) | 1 << 1);
        ep.vc1_capability
            .modify(VcCapability::MAX_TIME_SLOTS.val(0xa));
        mch.setbits8(0x3c, 7);

        // Traffic class 7 is the isochronous one.
        let tc0 = ep.vc1_control.read(VcControl::TC_MAP) & 1;
        ep.vc1_control
            .modify(VcControl::ID.val(1) + VcControl::TC_MAP.val(1 << 7 | tc0));
        for (slot, value) in ep.vc1_arbitration.iter().zip(
            [0x0100_0001, 0x0004_0000, 0x0000_1000, 0x0000_0040]
                .iter()
                .cycle(),
        ) {
            slot.set(*value);
        }
        // The table is loaded on the second write.
        let load = ep.vc1_control.get() | VcControl::LOAD_TABLE::SET.value;
        ep.vc1_control.set(load);
        ep.vc1_control.set(load);
        wait_clear(&ep.vc1_status, VcStatus::TABLE_LOADING)?;
        ep.vc1_control.modify(VcControl::ENABLE::SET);
        wait_clear(&ep.vc1_status, VcStatus::NEGOTIATING)?;

        ep.element.modify(LinkDescription::COMPONENT.val(1));
        let link = LinkDescription::COMPONENT.val(1) + LinkDescription::VALID::SET;
        ep.link1.modify(link);
        ep.link1_address.set(self.config.dmibar as u32);
        ep.link2.modify(link);
        ep.link3.modify(link);
        Ok(())
    }

    fn offer_dmi_channels(&self) {
        let dmi = self.dmibar();
        // The private channel, which the southbridge need not answer.
        dmi.write32(0x2c, 0x8600_0000);
        dmi.clrsetbits32(0x1b0, 0x00ff_0000, 0x0040_0000);
        let _ = fstart_arch::wait_us(1000, || dmi.read16(0x32) & 1 << 1 == 0);
        dmi.clrbits32(0x204, 0x0c00);
        dmi.clrsetbits32(0x0f0, 0x3000, 0x2000);

        // Clear the error status.
        dmi.write32(0x1c4, u32::MAX);
        dmi.write32(0x1d0, u32::MAX);

        dmi.write8(0x14, 1);
        dmi.write8(0x04, 1);
        dmi.reg(DMI_VC1_CONTROL).modify(
            VcControl::ID.val(1)
                + VcControl::TC_MAP.val(1 << 7)
                + VcControl::ARBITRATION.val(4)
                + VcControl::ENABLE::SET,
        );
    }

    /// Finish DMI once the southbridge has accepted its channels.
    pub(super) fn finish_links(&self) -> Result<(), ServiceError> {
        let dmi = self.dmibar();
        wait_clear(&dmi.reg(DMI_VC1_STATUS), VcStatus::NEGOTIATING)?;

        // Advertise L0s and L1, and tune the lanes.
        dmi.setbits32(0x84, 0x0c00);
        dmi.clrbits32(0xe00, 0x00a0_0001);
        dmi.clrbits32(0xe40, 0x00a0_0001);
        dmi.clrsetbits32(0xc28, 0x3e, 0x0e);
        dmi.setbits16(0xc2e, 0x0020);
        dmi.clrsetbits32(0xc30, 0x0700, 0x0100);
        dmi.clrsetbits32(0xc34, 0x03f0, 0x0070);
        dmi.setbits32(0xc34, 0x0001);
        dmi.clrsetbits32(0xc30, 0x0e00_0000, 0x0200_0000);
        dmi.setbits32(0xc30, 0x0080);

        // Power management of the link stays off.
        dmi.clrbits32(0x200, 3 << 26);
        dmi.clrsetbits16(0x210, 0xff09, 0x0109);
        dmi.clrbits16(0x88, 3);

        dmi.reg(DMI_ELEMENT)
            .modify(LinkDescription::COMPONENT.val(1));
        dmi.reg(DMI_LINK1).modify(
            LinkDescription::PORT.val(0)
                + LinkDescription::COMPONENT.val(2)
                + LinkDescription::VALID::SET,
        );
        dmi.write32(0x58, self.config.rcba as u32);
        dmi.reg(DMI_LINK2)
            .modify(LinkDescription::COMPONENT.val(1) + LinkDescription::VALID::SET);
        dmi.write32(0x68, self.config.epbar as u32);

        // Writing the capability registers back locks them.
        for offset in [0x308, 0x314, 0x324, 0x328, 0x334, 0x338] {
            dmi.write32(offset, dmi.read32(offset));
        }
        Ok(())
    }
}
