// SPDX-License-Identifier: MIT OR Apache-2.0
//! Native systemagent.c Gen9 graphics power management and display-audio setup.

use super::cpu::{Cpu, Family};
use crate::sunrise_point::pmc::MemoryBootMode;
use embedded_hal::delay::DelayNs;
use fstart_arch::x86::cpu::msr::{MsrAccess, PLATFORM_INFO, PlatformInfo};
use fstart_core::mmio::{MmioBus, RegisterArrayExt as _};
use fstart_core::services::poll_tries;
use fstart_pci::EcamDevice;
use tock_registers::{
    BorrowedBus, DataType, Read, Write,
    interfaces::{Readable, Writeable},
    register_bitfields, register_map,
};

pub(crate) const MMIO_BYTES: usize = 0x20_0000;
register_bitfields![u32,
    WakeRequest [
        ENABLE OFFSET(0) NUMBITS(1) [],
        MASK OFFSET(16) NUMBITS(1) []
    ],
    WakeAck [ ACTIVE OFFSET(0) NUMBITS(1) [] ],
    Mailbox [
        COMMAND OFFSET(0) NUMBITS(8) [],
        BUSY OFFSET(31) NUMBITS(1) []
    ],
    Config0 [
        FEATURES OFFSET(1) NUMBITS(3) [],
        SAMPLE_PART OFFSET(30) NUMBITS(1) [],
        LOCK OFFSET(31) NUMBITS(1) []
    ],
    GatingFeatures [
        BIT20 OFFSET(20) NUMBITS(1) [],
        BIT25 OFFSET(25) NUMBITS(1) []
    ],
    GatingControl [
        FIELD24 OFFSET(24) NUMBITS(2) [],
        FIELD26 OFFSET(26) NUMBITS(2) []
    ],
    SpcControl [
        BIT24 OFFSET(24) NUMBITS(1) [],
        BIT26 OFFSET(26) NUMBITS(1) [],
        BIT31 OFFSET(31) NUMBITS(1) []
    ],
    CdclkControl [
        DECIMAL OFFSET(0) NUMBITS(11) [],
        FREQUENCY_MODE OFFSET(19) NUMBITS(1) [],
        FREQUENCY OFFSET(26) NUMBITS(2) []
    ],
    CdclkPll [
        ACK OFFSET(30) NUMBITS(1) [],
        ENABLE OFFSET(31) NUMBITS(1) []
    ],
    DisplayPowerWell [
        MISC_ACK OFFSET(0) NUMBITS(1) [],
        MISC_REQUEST OFFSET(1) NUMBITS(1) [],
        PG1_ACK OFFSET(28) NUMBITS(1) [],
        PG1_REQUEST OFFSET(29) NUMBITS(1) [],
        PG2_ACK OFFSET(30) NUMBITS(1) [],
        PG2_REQUEST OFFSET(31) NUMBITS(1) []
    ],
    DisplayFuse [
        PG2 OFFSET(25) NUMBITS(1) [],
        PG1 OFFSET(26) NUMBITS(1) [],
        PCH OFFSET(27) NUMBITS(1) []
    ],
    ResetHandshake [ ENABLE OFFSET(4) NUMBITS(1) [] ],
    // Display audio frequency control (GTTMMADR + 0x65900, 32-bit).
    DisplayAudio [
        CLOCK48 OFFSET(3) NUMBITS(1) [],
        CLOCK96 OFFSET(4) NUMBITS(1) [],
        TMODE OFFSET(15) NUMBITS(1) []
    ],
    DpllControl [ LINK_RATE OFFSET(1) NUMBITS(3) [] ]
];
register_map! {
    #![bus(MmioBus)]
    spc_group {
        0x00 => _,
        0x08 => low: [SpcControl::Register; 3] { Read, Write },
        0x14 => _,
        0x88 => high: [SpcControl::Register; 3] { Read, Write },
        0x94 => _: 0x6c,
    },
    gt_registers {
        0x00 => _,
        0x0d00 => config0: Config0::Register { Read, Write },
        0x0d04 => _,
        0x0d40 => reg_d40: u32 { Read, Write },
        0x0d44 => _,
        0x0d48 => reg_d48: u32 { Read, Write },
        0x0d4c => _,
        0x0d84 => render_ack: WakeAck::Register { Read },
        0x0d88 => media_ack: WakeAck::Register { Read },
        0x0d8c => _,
        0x0fdc => gating_control: GatingControl::Register { Read, Write },
        0x0fe0 => _,
        0x2050 => render_idle: u32 { Read, Write },
        0x2054 => render_wake: u32 { Read, Write },
        0x2058 => _,
        0x4090 => reg_4090: u32 { Read, Write },
        0x4094 => _,
        0x9044 => reg_9044: u32 { Read, Write },
        0x9048 => _,
        0x9120 => gating_features: GatingFeatures::Register { Read },
        0x9124 => _,
        0x9400 => reg_9400: u32 { Read, Write },
        0x9404 => reg_9404: u32 { Read, Write },
        0x9408 => reg_9408: u32 { Read, Write },
        0x940c => reg_940c: u32 { Read, Write },
        0x9410 => _,
        0x9424 => reg_9424: u32 { Read, Write },
        0x9428 => _,
        0xa000 => reg_a000: u32 { Read, Write },
        0xa004 => _,
        0xa008 => reg_a008: u32 { Read, Write },
        0xa00c => reg_a00c: u32 { Read, Write },
        0xa010 => reg_a010: u32 { Read, Write },
        0xa014 => reg_a014: u32 { Read, Write },
        0xa018 => _,
        0xa024 => reg_a024: u32 { Read, Write },
        0xa028 => _,
        0xa02c => reg_a02c: u32 { Read, Write },
        0xa030 => reg_a030: u32 { Read, Write },
        0xa034 => _,
        0xa068 => reg_a068: u32 { Read, Write },
        0xa06c => reg_a06c: u32 { Read, Write },
        0xa070 => reg_a070: u32 { Read, Write },
        0xa074 => _,
        0xa090 => reg_a090: u32 { Read, Write },
        0xa094 => reg_a094: u32 { Read, Write },
        0xa098 => reg_a098: u32 { Read, Write },
        0xa09c => reg_a09c: u32 { Read, Write },
        0xa0a0 => _,
        0xa0a8 => reg_a0a8: u32 { Read, Write },
        0xa0ac => reg_a0ac: u32 { Read, Write },
        0xa0b0 => reg_a0b0: u32 { Read, Write },
        0xa0b4 => _,
        0xa0b8 => reg_a0b8: u32 { Read, Write },
        0xa0bc => _,
        0xa168 => reg_a168: u32 { Read, Write },
        0xa16c => _,
        0xa180 => reg_a180: u32 { Read, Write },
        0xa184 => _,
        0xa188 => force_wake: WakeRequest::Register { Read, Write },
        0xa18c => _,
        0xa194 => reg_a194: u32 { Read, Write },
        0xa198 => _,
        0xa214 => reg_a214: u32 { Read, Write },
        0xa218 => reg_a218: u32 { Read, Write },
        0xa21c => _,
        0xa248 => reg_a248: u32 { Read, Write },
        0xa24c => _,
        0xa250 => reg_a250: u32 { Read, Write },
        0xa254 => _,
        0xa25c => reg_a25c: u32 { Read, Write },
        0xa260 => _,
        0xa270 => media_wake: WakeRequest::Register { Read, Write },
        0xa274 => _,
        0xa278 => render_wake_request: WakeRequest::Register { Read, Write },
        0xa27c => _,
        0xc3e4 => reg_c3e4: u32 { Read, Write },
        0xc3e8 => _,
        0x12050 => video_idle: u32 { Read, Write },
        0x12054 => video_wake: u32 { Read, Write },
        0x12058 => _,
        0x1a050 => enhance_idle: u32 { Read, Write },
        0x1a054 => enhance_wake: u32 { Read, Write },
        0x1a058 => _,
        0x1c050 => video2_idle: u32 { Read, Write },
        0x1c054 => video2_wake: u32 { Read, Write },
        0x1c058 => _,
        0x22050 => blitter_idle: u32 { Read, Write },
        0x22054 => blitter_wake: u32 { Read, Write },
        0x22058 => _,
        0x24000 => spc: [spc_group; 8],
        0x24800 => _,
        0x42000 => display_fuse: DisplayFuse::Register { Read },
        0x42004 => _,
        0x4402c => reg_4402c: u32 { Read, Write },
        0x44030 => _,
        0x45008 => dbuf_ctl: u32 { Read, Write },
        0x4500c => _,
        0x45400 => display_power: DisplayPowerWell::Register { Read, Write },
        0x45404 => _,
        0x46000 => cdclk: CdclkControl::Register { Read, Write },
        0x46004 => _,
        0x46010 => cdclk_pll: CdclkPll::Register { Read, Write },
        0x46014 => _,
        0x46408 => reset_handshake: ResetHandshake::Register { Read, Write },
        0x4640c => _,
        0x65900 => display_audio: DisplayAudio::Register { Read, Write },
        0x65904 => _,
        0x6c058 => dpll: DpllControl::Register { Read },
        0x6c05c => _,
        0x130044 => force_ack: WakeAck::Register { Read },
        0x130048 => _,
        0x138124 => mailbox: Mailbox::Register { Read, Write },
        0x138128 => mailbox_data: u32 { Read, Write },
        0x13812c => mailbox_data_high: u32 { Read, Write },
        0x138130 => _: 0xc7ed0,
    },
}
use gt_registers::Interface as _;
use spc_group::Interface as _;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    Mapping,
    Device,
    BarChanged,
    RetainedMemory,
    Cpu,
    ForceWake,
    MediaWake,
    RenderWake,
    Mailbox,
    DisplayFuse,
    DisplayPower,
    DisplayPll,
}

pub struct Graphics<'a> {
    igd: EcamDevice,
    registers: gt_registers::Real<BorrowedBus<'a, MmioBus>>,
    physical: u64,
}
impl<'a> Graphics<'a> {
    /// # Safety
    /// Own the actual Gen9 IGD, its PCI configuration, and the first 2 MiB of
    /// its GTTMMADR mapped UC at virtual_base for 'a. No concurrent GPU/PCI/DMA
    /// owner may change this assignment. This does not initialize a framebuffer.
    pub unsafe fn at(
        igd: EcamDevice,
        virtual_base: usize,
        physical: u64,
        mapped_length: usize,
    ) -> Result<Self, Error> {
        if virtual_base == 0
            || virtual_base & 0xfff != 0
            || physical == 0
            || physical & 0xfff != 0
            || mapped_length < MMIO_BYTES
            || virtual_base.checked_add(MMIO_BYTES - 1).is_none()
        {
            return Err(Error::Mapping);
        }
        let result = Self {
            igd,
            // SAFETY: validated non-zero aligned base spanning MMIO_BYTES, owned for 'a.
            registers: unsafe {
                gt_registers::Real::new(BorrowedBus::new(MmioBus::from_addr(virtual_base)))
            },
            physical,
        };
        result.validate()?;
        Ok(result)
    }

    fn validate(&self) -> Result<(), Error> {
        let p = &self.igd;
        if p.address().segment() != 0
            || p.bus() != 0
            || p.dev() != 2
            || p.func() != 0
            || p.vendor_id() != 0x8086
            || p.read8(0x0b) != 3
        {
            return Err(Error::Device);
        }
        if p.read32(0x10) & 7 != 4 || p.memory_bar(0x10) != Some(self.physical) {
            return Err(Error::BarChanged);
        }
        Ok(())
    }

    /// Native cold graphics-PM sequence. Restore PCI decode/aperture state on
    /// error, but do not claim to undo partial GPU power/lock transitions.
    pub fn configure_pm(
        &self,
        cpu: Cpu,
        mode: MemoryBootMode,
        msrs: &impl MsrAccess,
        delay: &mut impl DelayNs,
    ) -> Result<(), Error> {
        self.validate()?;
        if !matches!(mode, MemoryBootMode::Cold | MemoryBootMode::S3) {
            return Err(Error::RetainedMemory);
        }
        if Cpu::from_signature(cpu.signature).map_err(|_| Error::Cpu)? != cpu {
            return Err(Error::Cpu);
        }
        let command = unsafe { self.igd.register::<u16, ()>(0x04) };
        let msac = unsafe { self.igd.register::<u8, ()>(0x62) };
        let old_command = command.get();
        let old_msac = msac.get();
        msac.set(old_msac & !0x1f);
        msac.set(msac.get() | 1);
        command.set(old_command | 6);
        let result = self.program_pm(cpu, mode, msrs, delay);
        msac.set(old_msac);
        command.set(old_command);
        result
    }

    fn program_pm(
        &self,
        cpu: Cpu,
        mode: MemoryBootMode,
        msrs: &impl MsrAccess,
        delay: &mut impl DelayNs,
    ) -> Result<(), Error> {
        let r = self.registers;
        r.reg_d40().set(0x80000000);
        r.reg_d48().set(1);
        r.force_wake()
            .write(WakeRequest::MASK::SET + WakeRequest::ENABLE::SET);
        wait(r.force_ack(), 1, 1, delay).map_err(|_| Error::ForceWake)?;
        r.config0().modify(Config0::FEATURES.val(7));
        r.reg_9044().set(r.reg_9044().get() | (1 << 30));
        r.reg_a250().set(0x1ff);
        r.reg_a25c().set(0x10);
        r.reg_a248().set(0x80000004);
        r.reg_a000().set(if cpu.stepping_id() <= 2 {
            0x703ff
        } else {
            0x70020
        });
        r.reg_a180().set(0xc5200000);
        r.reg_a194().set(r.reg_a194().get() | (1 << 5));
        r.reg_9424().set(0x7fd);
        r.reg_9400().set(0);
        r.reg_9404().set(0x40401000);
        r.reg_9408().set(0);
        r.reg_940c().set(0x02000001);
        r.reg_a008().set(0x03018000);
        r.reg_a00c().set(0x0c800000);
        r.media_wake()
            .write(WakeRequest::MASK::SET + WakeRequest::ENABLE::SET);
        wait(r.media_ack(), 1, 1, delay).map_err(|_| Error::MediaWake)?;
        r.render_wake_request()
            .write(WakeRequest::MASK::SET + WakeRequest::ENABLE::SET);
        wait(r.render_ack(), 1, 1, delay).map_err(|_| Error::RenderWake)?;
        r.reg_a214().set((r.reg_a214().get() & !1) | (1 << 31));
        r.reg_a218().set(r.reg_a218().get() & !1);
        // Unchanged opaque RC6 recipe from systemagent.c.
        fn rmw(reg: impl Read<DataType = u32> + Write, keep: u32, value: u32) {
            reg.set((reg.get() & keep) | value);
        }
        rmw(r.reg_a090(), 0x7fffffff, 0);
        rmw(r.reg_a098(), 0, 0x03e80000);
        rmw(r.reg_a09c(), 0, 0x00280000);
        rmw(r.reg_a0a8(), 0, 0x0001e848);
        rmw(r.reg_a0ac(), 0, 0x19);
        rmw(r.render_wake(), 0, 0xa);
        rmw(r.video_wake(), 0, 0xa);
        rmw(r.blitter_wake(), 0, 0xa);
        rmw(r.enhance_wake(), 0, 0xa);
        rmw(r.video2_wake(), 0, 0xa);
        rmw(r.render_idle(), 0, 0x10000);
        rmw(r.video_idle(), 0, 0x10000);
        rmw(r.blitter_idle(), 0, 0x10000);
        rmw(r.enhance_idle(), 0, 0x10000);
        rmw(r.video2_idle(), 0, 0x10000);
        rmw(r.reg_c3e4(), 0, 0xa);
        rmw(r.reg_a0b0(), 0, 0);
        rmw(r.reg_a0b8(), 0, 0xc350);
        rmw(r.reg_a010(), 0, 0xf4240);
        rmw(r.reg_a014(), 0, 0x12060000);
        rmw(r.reg_a02c(), 0, 0xe808);
        rmw(r.reg_a030(), 0, 0x3bd08);
        rmw(r.reg_a068(), 0, 0x101d0);
        rmw(r.reg_a06c(), 0, 0x55730);
        rmw(r.reg_a070(), 0, 0xa);
        rmw(r.reg_a168(), 0, 6);
        rmw(r.reg_a024(), 0, 0x592);
        if cpu.family == Family::Skylake {
            r.reg_4090().set(r.reg_4090().get() | (1 << 8));
        }
        r.reg_a090().set(0x88040000);
        wait(r.mailbox(), 1 << 31, 0, delay).map_err(|_| Error::Mailbox)?;
        r.mailbox_data().set(0);
        r.mailbox().set(0x80000004);
        wait(r.mailbox(), 1 << 31, 0, delay).map_err(|_| Error::Mailbox)?;
        r.reg_4402c().set(0x03000076);
        r.reg_a094().set(0x40000);
        r.media_wake()
            .write(WakeRequest::MASK::SET + WakeRequest::ENABLE::CLEAR);
        wait(r.media_ack(), 1, 0, delay).map_err(|_| Error::MediaWake)?;
        r.render_wake_request()
            .write(WakeRequest::MASK::SET + WakeRequest::ENABLE::CLEAR);
        wait(r.render_ack(), 1, 0, delay).map_err(|_| Error::RenderWake)?;
        r.force_wake()
            .write(WakeRequest::MASK::SET + WakeRequest::ENABLE::CLEAR);
        wait(r.force_ack(), 1, 0, delay).map_err(|_| Error::ForceWake)?;
        let mut spc = SpcControl::BIT31::SET;
        if !r.gating_features().is_set(GatingFeatures::BIT25) {
            r.gating_control().modify(GatingControl::FIELD26.val(1));
            spc = SpcControl::BIT26::SET;
        }
        if r.gating_features().is_set(GatingFeatures::BIT20) {
            r.gating_control().modify(GatingControl::FIELD24.val(1));
            spc = SpcControl::BIT24::SET;
        }
        // Preserve the source order, including the sparse 0x240xx/0x245xx groups.
        for (group, high, index) in [
            (6, false, 0),
            (6, false, 1),
            (6, false, 2),
            (6, true, 0),
            (6, true, 1),
            (6, true, 2),
            (7, false, 0),
            (7, false, 1),
            (7, false, 2),
            (7, true, 0),
            (7, true, 1),
            (7, true, 2),
            (0, false, 0),
            (0, true, 0),
            (0, true, 1),
            (0, true, 2),
            (1, false, 0),
            (1, false, 1),
            (1, false, 2),
            (1, true, 0),
            (1, true, 1),
            (1, true, 2),
            (4, false, 0),
            (4, false, 1),
            (4, false, 2),
            (4, true, 0),
            (4, true, 1),
            (4, true, 2),
            (5, false, 0),
            (5, false, 1),
            (5, false, 2),
            (2, false, 0),
            (2, false, 1),
            (2, false, 2),
            (2, true, 0),
            (2, true, 1),
            (2, true, 2),
        ] {
            if high {
                r.spc().at(group).high().at(index).modify(spc);
            } else {
                r.spc().at(group).low().at(index).modify(spc);
            }
        }
        let sample = msrs.reg(PLATFORM_INFO).read(PlatformInfo::SAMPLE_PART);
        r.config0()
            .modify(Config0::SAMPLE_PART.val(sample as u32) + Config0::LOCK::SET);
        r.cdclk()
            .modify(CdclkControl::DECIMAL.val(0x544) + CdclkControl::FREQUENCY.val(3));
        if mode == MemoryBootMode::S3 {
            // Native gt_cdclk_init() S3 resume path (systemagent.c): enable display
            // power wells, CDCLK PLL and DBUF because GOP does not run on resume.
            r.reset_handshake().modify(ResetHandshake::ENABLE::SET);
            let _ = wait(r.display_fuse(), 1 << 27, 1 << 27, delay);
            r.display_power().modify(DisplayPowerWell::PG1_REQUEST::SET);
            let _ = wait(r.display_power(), 1 << 28, 1 << 28, delay);
            let _ = wait(r.display_fuse(), 1 << 26, 1 << 26, delay);
            r.display_power().modify(DisplayPowerWell::PG2_REQUEST::SET);
            let _ = wait(r.display_power(), 1 << 30, 1 << 30, delay);
            let _ = wait(r.display_fuse(), 1 << 25, 1 << 25, delay);
            r.display_power()
                .modify(DisplayPowerWell::MISC_REQUEST::SET);
            let _ = wait(r.display_power(), 1, 1, delay);

            if mailbox_wait(r.mailbox(), delay).is_err() {
                fstart_log::warn!("GT: PCODE mailbox busy before CDCLK change");
                return Ok(());
            }
            let mut ready = false;
            for _ in 0..300 {
                r.mailbox_data().set(3);
                r.mailbox_data_high().set(0);
                r.mailbox().set(0x8000_0007);
                if mailbox_wait(r.mailbox(), delay).is_ok() && (r.mailbox_data().get() & 1 != 0) {
                    ready = true;
                    break;
                }
                delay.delay_us(10);
            }
            if !ready {
                fstart_log::warn!("GT: CDCLK initialization failed, not changing CDCLK");
                return Ok(());
            }
            r.cdclk_pll().modify(CdclkPll::ENABLE::SET);
            let _ = wait(r.cdclk_pll(), 1 << 30, 1 << 30, delay);
            r.cdclk()
                .modify(CdclkControl::DECIMAL.val(0x544) + CdclkControl::FREQUENCY.val(3));
            r.mailbox_data().set(3);
            r.mailbox_data_high().set(0);
            r.mailbox().set(0x8000_0007);
            let _ = mailbox_wait(r.mailbox(), delay);
            r.dbuf_ctl().set(r.dbuf_ctl().get() | (1 << 31));
            let _ = wait(r.dbuf_ctl(), 1 << 30, 1 << 30, delay);
        }
        Ok(())
    }

    /// Native display power-up before HDA codec detection; no display modeset.
    pub fn init_display_audio(&self, delay: &mut impl DelayNs) -> Result<(), Error> {
        self.validate()?;
        let command = unsafe { self.igd.register::<u16, ()>(0x04) };
        let old = command.get();
        command.set(old | 6);
        let result = self.power_display_audio(delay);
        command.set(old);
        result
    }

    fn power_display_audio(&self, delay: &mut impl DelayNs) -> Result<(), Error> {
        let r = self.registers;
        r.reset_handshake().modify(ResetHandshake::ENABLE::SET);
        wait(r.display_fuse(), 1 << 27, 1 << 27, delay).map_err(|_| Error::DisplayFuse)?;
        r.display_power().modify(
            DisplayPowerWell::PG2_REQUEST::SET
                + DisplayPowerWell::PG1_REQUEST::SET
                + DisplayPowerWell::MISC_REQUEST::SET,
        );
        wait(
            r.display_power(),
            (1 << 30) | (1 << 28) | 1,
            (1 << 30) | (1 << 28) | 1,
            delay,
        )
        .map_err(|_| Error::DisplayPower)?;
        wait(
            r.display_fuse(),
            (1 << 26) | (1 << 25),
            (1 << 26) | (1 << 25),
            delay,
        )
        .map_err(|_| Error::DisplayFuse)?;
        let frequency = r.cdclk().read(CdclkControl::FREQUENCY);
        if matches!(r.dpll().read(DpllControl::LINK_RATE), 4 | 5) {
            r.cdclk().modify(CdclkControl::FREQUENCY_MODE::SET);
            r.cdclk_pll().modify(CdclkPll::ENABLE::SET);
            let lock = wait(r.cdclk_pll(), 1 << 30, 1 << 30, delay);
            r.cdclk().modify(CdclkControl::FREQUENCY.val(frequency));
            r.cdclk().modify(CdclkControl::FREQUENCY_MODE::CLEAR);
            lock.map_err(|_| Error::DisplayPll)?;
        } else {
            r.cdclk_pll().modify(CdclkPll::ENABLE::SET);
            wait(r.cdclk_pll(), 1 << 30, 1 << 30, delay).map_err(|_| Error::DisplayPll)?;
        }
        Ok(())
    }

    pub fn configure_audio_frequency(&self, mhz96: bool, tmode2t: bool) -> Result<(), Error> {
        self.validate()?;
        let command = unsafe { self.igd.register::<u16, ()>(0x04) };
        let old = command.get();
        command.set(old | 6);
        self.registers.display_audio().modify(
            DisplayAudio::CLOCK48.val(u32::from(!mhz96))
                + DisplayAudio::CLOCK96.val(u32::from(mhz96))
                + DisplayAudio::TMODE.val(u32::from(!mhz96 && !tmode2t)),
        );
        command.set(old);
        Ok(())
    }
}

fn mailbox_wait<R: Read>(register: R, delay: &mut impl DelayNs) -> Result<(), ()>
where
    R::DataType: DataType<Value = u32>,
{
    // Native GT_MAILBOX_TIMEOUT_US = 100 us in 10 us steps.
    poll_tries(delay, 10, 10, || {
        (register.get() & (1 << 31) == 0).then_some(())
    })
    .ok_or(())
}

fn wait<R: Read>(register: R, mask: u32, expected: u32, delay: &mut impl DelayNs) -> Result<(), ()>
where
    R::DataType: DataType<Value = u32>,
{
    poll_tries(delay, 10_000, 10, || {
        (register.get() & mask == expected).then_some(())
    })
    .ok_or(())
}
