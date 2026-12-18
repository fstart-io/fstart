// SPDX-License-Identifier: MIT OR Apache-2.0
//! Native src/soc/intel/skylake/hda.c, PCH-H.
//! Source SHA256: 96a1c47d93cf59cf1e70733f8ccc0cbb0362e31789c12c3d17485632ace346bb.
//! The standard reset, codec
//! commands and verb programming remain in southbridge::hda. IGD operations
//! consume the NB's scoped real Graphics binding, never another BAR owner.
use super::{
    pcr::{self, Pcr, Port},
    pmc::{self, PmcRegisters},
};
use crate::{
    skylake::sa_graphics_pm::{self, Graphics},
    southbridge::hda::{
        CodecAddr, CodecMask, ControllerError, HdaConfig, HdaController, hda_get_param, hda_verb,
    },
};
use embedded_hal::delay::DelayNs;
use fstart_core::mmio::{BarReg, MmioWindow};
use fstart_pci::{EcamDevice, PCI_COMMAND_BITS, PciWindow, PciWindowKind};
use tock_registers::{
    interfaces::{ReadWriteable, Readable, Writeable},
    register_bitfields,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Dsp {
    Disabled,
    Uaa,
    Adsp,
}
#[derive(Debug, Clone, Copy)]
pub enum Policy {
    Disabled,
    Enabled {
        dsp: Dsp,
        vc1: bool,
        verbs: &'static HdaConfig,
    },
}
impl Policy {
    pub const fn enabled(self) -> bool {
        matches!(self, Self::Enabled { .. })
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    Device,
    Resource,
    Locked,
    MissingDisplayAudio,
    LinkInactive,
    LinkActive,
    Frequency,
    Pcr(pcr::Error),
    Codec(ControllerError),
    Graphics(sa_graphics_pm::Error),
}
impl From<pcr::Error> for Error {
    fn from(e: pcr::Error) -> Self {
        Self::Pcr(e)
    }
}
impl From<ControllerError> for Error {
    fn from(e: ControllerError) -> Self {
        Self::Codec(e)
    }
}
impl From<sa_graphics_pm::Error> for Error {
    fn from(e: sa_graphics_pm::Error) -> Self {
        Self::Graphics(e)
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    Disabled,
    NoCodecs,
    Parked6Mhz {
        detected: CodecMask,
    },
    Active {
        detected: CodecMask,
        programmed: CodecMask,
    },
}
register_bitfields![u32,
    ClockGate [ SROTCGE OFFSET(18) NUMBITS(1) [] ],
    Sem1 [
        FIFO OFFSET(9) NUMBITS(2) [],
        TMODE OFFSET(12) NUMBITS(1) [],
        LFLCS OFFSET(24) NUMBITS(1) []
    ],
    Sem2 [
        DUM OFFSET(23) NUMBITS(1) [],
        VC1 OFFSET(24) NUMBITS(1) [],
        BSMT OFFSET(26) NUMBITS(2) []
    ],
    Sem3 [ EXTEND OFFSET(20) NUMBITS(2) [] ],
    Sem4 [ EXTEND OFFSET(20) NUMBITS(2) [] ],
    Function [
        HDASD OFFSET(0) NUMBITS(1) [],
        ADSPD OFFSET(2) NUMBITS(1) [],
        CGD OFFSET(3) NUMBITS(1) [],
        BCLD OFFSET(4) NUMBITS(1) [],
        PGD OFFSET(5) NUMBITS(1) []
    ],
    Apll0 [
        VALUE OFFSET(16) NUMBITS(7) [],
        TOP OFFSET(26) NUMBITS(6) []
    ],
    Apll1 [ VALUE OFFSET(8) NUMBITS(6) [] ],
    Apll2 [
        VALUE OFFSET(0) NUMBITS(5) [],
        TOP OFFSET(8) NUMBITS(4) []
    ],
    IoBufferControl [ OSEL OFFSET(8) NUMBITS(2) [] ],
    PowerTiming [ WIDTH OFFSET(4) NUMBITS(3) [] ],
    TrafficClass [ HCDT OFFSET(1) NUMBITS(1) [] ],
    Shadow [ DISABLE OFFSET(8) NUMBITS(1) [] ],
    Processing [ ENABLE OFFSET(30) NUMBITS(1) [] ],
    Link [
        FREQUENCY OFFSET(0) NUMBITS(4) [],
        SPA OFFSET(16) NUMBITS(1) [],
        CPA OFFSET(23) NUMBITS(1) []
    ]
];
register_bitfields![u16,
    PowerCapability [ PME_STATES OFFSET(11) NUMBITS(5) [] ],
    PowerState [
        STATE OFFSET(0) NUMBITS(2) [],
        PME_STATUS OFFSET(15) NUMBITS(1) []
    ]
];
register_bitfields![u8,
    Latency [ VALUE OFFSET(0) NUMBITS(7) [] ],
    PowerControl [
        LOW OFFSET(0) NUMBITS(3) [],
        BIT3 OFFSET(3) NUMBITS(1) [],
        BIT5 OFFSET(5) NUMBITS(1) []
    ]
];
/// OUTPAY, BAR0 + 0x04, 16 bits.
const OUTPAY: BarReg<u16> = BarReg::new(0x04);
/// INPAY, BAR0 + 0x06, 16 bits.
const INPAY: BarReg<u16> = BarReg::new(0x06);
/// Processing pipe control, BAR0 + 0x804, 32 bits.
const PROCESSING: BarReg<u32, Processing::Register> = BarReg::new(0x804);
/// Link control of the analog and of the display link, BAR0 + 0xc44 and
/// BAR0 + 0xc84, 32 bits each.
const LINK_CONTROL: [BarReg<u32, Link::Register>; 2] = [BarReg::new(0xc44), BarReg::new(0xc84)];
/// Latency, BAR0 + 0x1048, 8 bits.
const LATENCY: BarReg<u8, Latency::Register> = BarReg::new(0x1048);
/// Power control, BAR0 + 0x104b, 8 bits.
const POWER: BarReg<u8, PowerControl::Register> = BarReg::new(0x104b);
/// How much of BAR0 this driver uses: up to the end of the power control.
const BAR_USED: u32 = POWER.offset() + 1;
fn require(device: &EcamDevice) -> Result<(), Error> {
    if device.address().segment() != 0
        || device.bus() != 0
        || device.dev() != 0x1f
        || device.func() != 3
        || device.vendor_id() != 0x8086
        || device.read16(0x0a) != 0x0403
    {
        return Err(Error::Device);
    }
    Ok(())
}
/// Native disable/hide is BEFORE PCI enumeration. No software-unhide or late
/// decode takeover is attempted for a disabled/locked function.
/// # Safety
/// Own actual mapped PCH-H PCI/PCR/PWRM in the authenticated cold successor,
/// before ST/NST function-disable lockdown, with no other device/SMI owner.
pub(crate) unsafe fn prepare(pcr: &Pcr, pmc: &PmcRegisters, policy: Policy) -> Result<(), Error> {
    let device = EcamDevice::new(0, 0x1f, 3);
    let function = pcr.register::<Function::Register>(Port::Dsp, 0x530)?;
    if function.is_set(Function::BCLD) || pmc.function_disable.is_set(pmc::FunctionDisable::LOCK) {
        return Err(Error::Locked);
    }
    if policy.enabled() {
        require(&device)?;
        if function.is_set(Function::HDASD)
            || pmc.non_static_disable.is_set(pmc::NonStaticDisable::ADSP)
        {
            return Err(Error::Locked);
        }
        return Ok(());
    }
    if device.is_present() {
        require(&device)?;
        unsafe { device.register::<u16, PowerState::Register>(0x54) }
            .modify(PowerState::STATE.val(3) + PowerState::PME_STATUS::CLEAR);
    }
    pmc.non_static_disable
        .modify(pmc::NonStaticDisable::ADSP::SET);
    function.modify(Function::CGD::CLEAR);
    function.modify(
        Function::PGD::CLEAR + Function::BCLD::SET + Function::ADSPD::SET + Function::HDASD::SET,
    );
    let shadow = pcr.register::<Shadow::Register>(Port::Psf3, 0x191c)?;
    shadow.modify(Shadow::DISABLE::SET);
    if !pmc.non_static_disable.is_set(pmc::NonStaticDisable::ADSP)
        || !function.matches_all(
            Function::CGD::CLEAR
                + Function::PGD::CLEAR
                + Function::BCLD::SET
                + Function::ADSPD::SET
                + Function::HDASD::SET,
        )
        || !shadow.is_set(Shadow::DISABLE)
    {
        return Err(Error::Locked);
    }
    Ok(())
}

struct NativeHda<'a> {
    device: EcamDevice,
    bar: MmioWindow,
    codec: HdaController,
    pcr: &'a Pcr,
    kind: super::dmi::Kind,
}
impl NativeHda<'_> {
    fn configure(&self, dsp: Dsp, vc1: bool) -> Result<(), Error> {
        let d = &self.device;
        let function = self.pcr.register::<Function::Register>(Port::Dsp, 0x530)?;
        if function.is_set(Function::BCLD) || function.is_set(Function::HDASD) {
            return Err(Error::Locked);
        }
        match dsp {
            Dsp::Disabled => {}
            Dsp::Uaa => d.write8(9, 0x80),
            Dsp::Adsp => d.write8(0xa, 1),
        }
        unsafe { d.register::<u16, PCI_COMMAND_BITS::Register>(4) }
            .modify(PCI_COMMAND_BITS::MEMORY_SPACE::SET);
        unsafe { d.register::<u16, PowerCapability::Register>(0x52) }
            .modify(PowerCapability::PME_STATES.val(0x18));
        unsafe { d.register::<u32, ClockGate::Register>(0x48) }.modify(ClockGate::SROTCGE::CLEAR);
        unsafe { d.register::<u32, Sem1::Register>(0xc0) }
            .modify(Sem1::LFLCS::CLEAR + Sem1::FIFO.val(3));
        unsafe { d.register::<u32, Sem2::Register>(0xc4) }
            .modify(Sem2::BSMT.val(1) + Sem2::DUM::SET + Sem2::VC1.val(u32::from(vc1)));
        unsafe { d.register::<u32, Sem3::Register>(0xc8) }.modify(Sem3::EXTEND.val(2));
        unsafe { d.register::<u32, Sem4::Register>(0xd0) }.modify(Sem4::EXTEND.val(3));
        self.pcr
            .register::<Apll0::Register>(Port::Dsp, 0x610)?
            .modify(Apll0::TOP.val(0x3f) + Apll0::VALUE.val(0x1e));
        self.pcr
            .register::<Apll1::Register>(Port::Dsp, 0x614)?
            .modify(Apll1::VALUE.val(0x1e));
        self.pcr
            .register::<Apll2::Register>(Port::Dsp, 0x618)?
            .modify(Apll2::TOP.val(1) + Apll2::VALUE.val(0x1d));
        // The I/O buffer ownership select (0x61c) is LP-only (0 = HD-Audio link).
        if self.kind == super::dmi::Kind::Lp {
            self.pcr
                .register::<IoBufferControl::Register>(Port::Dsp, 0x61c)?
                .modify(IoBufferControl::OSEL.val(0));
        }
        self.pcr
            .register::<PowerTiming::Register>(Port::Dsp, 0x628)?
            .modify(PowerTiming::WIDTH.val(6));
        if vc1 {
            self.pcr
                .register::<TrafficClass::Register>(Port::Dsp, 0xe4)?
                .modify(TrafficClass::HCDT::SET);
        }
        function.modify(
            Function::PGD::CLEAR
                + Function::CGD::CLEAR
                + Function::BCLD::SET
                + Function::ADSPD.val(u32::from(dsp == Dsp::Disabled)),
        );
        if !function.matches_all(
            Function::PGD::CLEAR
                + Function::CGD::CLEAR
                + Function::BCLD::SET
                + Function::ADSPD.val(u32::from(dsp == Dsp::Disabled)),
        ) {
            return Err(Error::Locked);
        }
        if dsp != Dsp::Disabled {
            self.bar.reg(PROCESSING).modify(Processing::ENABLE::SET);
        }
        Ok(())
    }
    fn wait_link(&self, link: usize, active: bool, delay: &mut impl DelayNs) -> bool {
        for sample in 0..=1000 {
            if self.bar.reg(LINK_CONTROL[link]).is_set(Link::CPA) == active {
                return true;
            }
            if sample != 1000 {
                delay.delay_us(1);
            }
        }
        false
    }
    fn set_frequency(
        &self,
        link: usize,
        frequency: u32,
        graphics: Option<&Graphics<'_>>,
        delay: &mut impl DelayNs,
    ) -> Result<(), Error> {
        let control = self.bar.reg(LINK_CONTROL[link]);
        control.modify(Link::SPA::CLEAR);
        if !self.wait_link(link, false, delay) {
            return Err(Error::LinkInactive);
        }
        if link == 0 {
            self.bar.reg(OUTPAY).set(0x3c);
            self.bar.reg(INPAY).set(0x1c);
        } else {
            graphics
                .ok_or(Error::MissingDisplayAudio)?
                .configure_audio_frequency(true, true)?;
            unsafe { self.device.register::<u32, Sem1::Register>(0xc0) }.modify(Sem1::TMODE::CLEAR);
        }
        control.modify(Link::FREQUENCY.val(frequency));
        control.modify(Link::SPA::SET);
        // Unlike the source's warning-only path, a missing CPA is not success.
        if !self.wait_link(link, true, delay) {
            return Err(Error::LinkActive);
        }
        Ok(())
    }
    fn frequencies(
        &self,
        detected: CodecMask,
        graphics: Option<&Graphics<'_>>,
        delay: &mut impl DelayNs,
    ) -> Result<(), Error> {
        for codec in detected.addresses() {
            let sdi = codec.get();
            if sdi > 2 || sdi == 2 && graphics.is_none() {
                continue;
            }
            let (link, frequency) = if sdi == 2 { (1, 4) } else { (0, 2) };
            if link == 0 {
                self.bar.reg(INPAY).set(0x1c);
            }
            let support = self.codec.send_verb(hda_get_param(codec, 0, 0x16), delay)?;
            if support & (1 << frequency) == 0 {
                continue;
            }
            let query = hda_verb(codec, 0, 0xf37, 0);
            if self.codec.send_verb(query, delay)? & (1 << frequency) != 0 {
                continue;
            }
            self.set_frequency(link, frequency, graphics, delay)?;
            delay.delay_us(600);
            if self.codec.send_verb(query, delay)? & (1 << frequency) == 0 {
                // Source default restore (24 MHz analog / 96 MHz display),
                // with actual re-verification rather than presumed recovery.
                self.set_frequency(link, frequency, graphics, delay)?;
                delay.delay_us(600);
                if self.codec.send_verb(query, delay)? & (1 << frequency) == 0 {
                    return Err(Error::Frequency);
                }
            }
        }
        Ok(())
    }
}
/// Actual allocated BAR and scoped NB engine only; no hardcoded temporary BAR.
/// # Safety
/// Native cold mainstage owns PCI/PCR/HDA and the complete allocator-provided
/// BAR mapping as UC. No OS, DMA, AP or SMI client competes. All errors after
/// writes are fatal partial initialization, not a retry/rollback token.
pub(crate) unsafe fn initialize(
    pcr: &Pcr,
    kind: super::dmi::Kind,
    policy: Policy,
    window: Option<PciWindow>,
    audio: Option<(&Graphics<'_>, bool, bool)>,
    delay: &mut impl DelayNs,
) -> Result<Outcome, Error> {
    let Policy::Enabled { dsp, vc1, verbs } = policy else {
        return Ok(Outcome::Disabled);
    };
    let device = EcamDevice::new(0, 0x1f, 3);
    require(&device)?;
    let window = window.ok_or(Error::Resource)?;
    let base = usize::try_from(window.base).map_err(|_| Error::Resource)?;
    if window.kind != PciWindowKind::Mmio
        || fstart_pci::PCI_MEMORY_BAR::PREFETCHABLE.is_set(device.read32(0x10))
        || base == 0
        || base & 0xfff != 0
        || window.size < u64::from(BAR_USED)
        || window.base.checked_add(window.size).is_none()
        || base.checked_add(BAR_USED as usize - 1).is_none()
        || device.memory_bar(0x10) != Some(window.base)
    {
        return Err(Error::Resource);
    }
    // The native HDA BAR assignment is below 4 GiB. Never truncate a canonical
    // 64-bit allocation as the source does when it clears HDAUBA.
    if window.base >= 1 << 32 {
        return Err(Error::Resource);
    }
    if EcamDevice::new(0, 2, 0).is_present() && audio.is_none() {
        return Err(Error::MissingDisplayAudio);
    }
    // SAFETY: the BAR checked above, mapped by the caller's contract.
    let bar = unsafe { MmioWindow::new(base, BAR_USED) };
    let native = NativeHda {
        device,
        bar,
        codec: HdaController::new(bar).ok_or(Error::Resource)?,
        pcr,
        kind,
    };
    native.configure(dsp, vc1)?;
    // Source-order GPU display power-up belongs HERE, before codec discovery,
    // not a second independent owner or an earlier duplicate SA invocation.
    if let Some((graphics, mhz96, tmode2t)) = audio {
        graphics.init_display_audio(delay)?;
        graphics.configure_audio_frequency(mhz96, tmode2t)?;
    }
    let graphics = audio.map(|(graphics, _, _)| graphics);
    let detected = native.codec.detect_codecs(CodecMask::ALL, delay)?;
    if detected.is_empty() {
        return Ok(Outcome::NoCodecs);
    }
    native.frequencies(detected, graphics, delay)?;
    bar.reg(LATENCY).modify(Latency::VALUE.val(0x29));
    bar.reg(POWER)
        .modify(PowerControl::LOW.val(0) + PowerControl::BIT3::SET + PowerControl::BIT5::SET);
    let first = CodecAddr::new(0);
    if detected.contains(first)
        && native
            .codec
            .send_verb(hda_verb(first, 0, 0xf37, 0), delay)?
            & 1
            != 0
    {
        native.codec.enter_reset(delay)?;
        unsafe { device.register::<u16, PowerState::Register>(0x54) }
            .modify(PowerState::STATE.val(3) + PowerState::PME_STATUS::CLEAR);
        return Ok(Outcome::Parked6Mhz { detected });
    }
    // Shared azalia_audio_init's second discovery, then the real board verbs.
    let detected = native.codec.detect_codecs(CodecMask::ALL, delay)?;
    if detected.is_empty() {
        return Ok(Outcome::NoCodecs);
    }
    // A failed command ends the init: no codec after it is programmed.
    let mut programmed = CodecMask::default();
    for addr in detected.addresses() {
        if native.codec.program_codec(addr, verbs, delay)? {
            programmed.insert(addr);
        }
    }
    Ok(Outcome::Active {
        detected,
        programmed,
    })
}
