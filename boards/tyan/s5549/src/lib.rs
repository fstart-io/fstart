// SPDX-License-Identifier: MIT OR Apache-2.0
//! Tyan S5549GM4NE-D43-4F: a Xeon D-2100 (Skylake-D) with its Lewisburg PCH
//! and an AST2500 BMC. The wiring is what the vendor's V7.00 firmware sets up
//! on a running board.
#![no_std]

pub mod acpi;
mod gpio;
#[cfg(feature = "smm")]
mod smm;

use fstart_core::{
    ConstVec, FlashLayout, IntelIfdFlashLayout, IntelIfdRegion as Kind,
    IntelIfdRegionConfig as Region,
};
use fstart_driver_intel::{
    lewisburg,
    pch::{lpc, pmc::AfterPowerLoss},
    skylake_sp::{
        self,
        iio::{IioPort, IouLanes, PchPort, Split},
    },
    southbridge::lpc::LpcGenericIoDecode,
};
use fstart_driver_uart::ns16550::{AccessMode, Ns16550Config};
use fstart_platform_intel::{
    facts::{BoardFacts, IntelBoardFacts},
    skylake_sp::{Config, SkylakeSpLewisburg},
};

pub struct Board;

/// The regions of the board's descriptor. The 10 GbE region has the MAC
/// addresses of the X722.
const FLASH: IntelIfdFlashLayout = {
    const fn region(kind: Kind, offset: u32, end: u32) -> Region {
        Region {
            kind,
            offset,
            size: end - offset,
        }
    }
    let descriptor = region(Kind::Descriptor, 0, 0x1000);
    IntelIfdFlashLayout::new(
        ConstVec::new(descriptor)
            .push(descriptor)
            .push(region(Kind::Me, 0x1000, 0xa1_6000))
            .push(region(Kind::Pdr, 0xa1_6000, 0xa2_6000))
            .push(region(Kind::DevExp, 0xa2_6000, 0xa3_6000))
            .push(region(Kind::Gbe10_0, 0xa3_6000, 0xff_0000))
            .push(region(Kind::Ptt, 0xff_0000, 0x100_0000))
            .push(region(Kind::Bios, 0x100_0000, 0x200_0000)),
    )
};

/// COM1, which the BMC shows as the host's console.
const CONSOLE_BASE: u16 = 0x3f8;

static NORTHBRIDGE: skylake_sp::Config = skylake_sp::Config {
    ecam_base: 0x8000_0000,
    vtd: true,
    hyper_threading: true,
    lanes: &[
        IouLanes::new(1, Split::X16),
        IouLanes::new(2, Split::X8X4X4),
        IouLanes::new(3, Split::X16),
    ],
    iio_ports: &[
        // J12, x8.
        IioPort::new(1, b'A', false),
        IioPort::new(1, b'B', true),
        IioPort::new(1, b'C', true),
        IioPort::new(1, b'D', true),
        // J27384, x8, then J26 and J24, x4.
        IioPort::new(2, b'A', false),
        IioPort::new(2, b'B', true),
        IioPort::new(2, b'C', false),
        IioPort::new(2, b'D', false),
        // The PCH's uplink, with the X722 behind it.
        IioPort::new(3, b'A', false),
        IioPort::new(3, b'B', true),
        IioPort::new(3, b'C', true),
        IioPort::new(3, b'D', true),
    ],
    // An empty x1 port, and the BMC's display.
    pch_ports: &[PchPort::new(0), PchPort::new(3)],
    dimms_per_channel: 2,
};

static SOUTHBRIDGE: lewisburg::Config = lewisburg::Config {
    decodes: lpc::DecodeConfig {
        // COM A at 0x3f8, COM B at 0x2f8.
        io_decode: lpc::IoDecode::COM_A.val(0).value | lpc::IoDecode::COM_B.val(1).value,
        io_enable: lpc::IoEnable::COM_A::SET.value
            | lpc::IoEnable::COM_B::SET.value
            | lpc::IoEnable::SUPERIO_2E::SET.value,
        // The BMC's IPMI KCS interface.
        generic_io: &[LpcGenericIoDecode {
            base: 0xca0,
            size: 0x10,
        }],
        generic_memory: None,
    },
    pads: gpio::PADS,
    after_power_loss: AfterPowerLoss::On,
    lan: false,
    hda: false,
};

static PLATFORM: Config = Config {
    northbridge: &NORTHBRIDGE,
    southbridge: &SOUTHBRIDGE,
    max_cpus: 32,
    // By channel. Channels C and F have no slots.
    memory_slots: &[
        "A0", "A1", "B0", "B1", "C0", "C1", //
        "D0", "D1", "E0", "E1", "F0", "F1",
    ],
};

impl IntelBoardFacts for Board {
    type Platform = SkylakeSpLewisburg;
    const CONFIG: &'static Config = &PLATFORM;
    const FACTS: BoardFacts = BoardFacts::new(FlashLayout::IntelIfd(FLASH), 0x200_0000);
}

#[must_use]
pub const fn console() -> Ns16550Config {
    Ns16550Config {
        regs: AccessMode::Pio {
            base: CONSOLE_BASE as u64,
        },
        clock_freq: 1_843_200,
        baud_rate: 115_200,
    }
}
