// SPDX-License-Identifier: MIT OR Apache-2.0
//! Intel ADL-S / RPL-S DDR5 SODIMM S17 RVP (lab board `riddler`, `00020`).
#![no_std]

pub mod acpi;
#[cfg(feature = "smm")]
mod smm;

use fstart_core::{
    ConstVec, FlashLayout, IntelIfdFlashLayout, IntelIfdRegion as Kind,
    IntelIfdRegionConfig as Region, memory::IfdVersion,
};
use fstart_driver_intel::{
    alderlake, alderlake_pch, southbridge::lpc::LpcGenericIoDecode, sunrise_point::lpc,
};
use fstart_driver_uart::ns16550::{AccessMode, Ns16550Config};
use fstart_platform_intel::{
    alderlake_p::{Config, RaptorLakeS, RaptorLakeSPchS},
    facts::{BoardFacts, IntelBoardFacts},
};

pub struct Board;

/// 32 MiB IFD v2 layout matching `riddler` (`00020`).
const FLASH: IntelIfdFlashLayout = {
    let descriptor = Region {
        kind: Kind::Descriptor,
        offset: 0,
        size: 0x1000,
    };
    IntelIfdFlashLayout::with_geometry(
        IfdVersion::V2,
        0x0200_0000,
        ConstVec::new(descriptor)
            .push(descriptor)
            .push(Region {
                kind: Kind::Ec,
                offset: 0x1000,
                size: 0x8_0000,
            })
            .push(Region {
                kind: Kind::Gbe,
                offset: 0x8_1000,
                size: 0x2000,
            })
            .push(Region {
                kind: Kind::Me,
                offset: 0x8_3000,
                size: 0x42_2000,
            })
            .push(Region {
                kind: Kind::DevExp2,
                offset: 0x4a_5000,
                size: 0xb5_b000,
            })
            .push(Region {
                kind: Kind::Bios,
                offset: 0x100_0000,
                size: 0x100_0000,
            }),
    )
};

/// Legacy COM1 behind eSPI/LPC.
const CONSOLE_BASE: u16 = 0x3f8;

static NORTHBRIDGE: alderlake::Config = alderlake::Config {
    rcomp_resistor: 0,
    rcomp_target: [0; 5],
    // 7-bit SMBus addresses for DDR5 SPD5118 hubs ([mc][dimm]).
    dimms: [[Some(0x50), Some(0x51)], [Some(0x52), Some(0x53)]],
    // riddler (RPL-S DDR5 SODIMM S17) is verified booting with Mobile MRC topology.
    user_bd: alderlake::UserBd::Mobile,
    tseg_size: alderlake::TsegSize::Mb8,
    dq_pins_interleaved: true,
    internal_gfx: false,
    vtd: false,
    sa_gv: false,
    uart_debug: true,
};

static SOUTHBRIDGE: alderlake_pch::Config = alderlake_pch::Config {
    decodes: lpc::DecodeConfig {
        io_decode: lpc::IoDecode::COM_A.val(0).value,
        io_enable: lpc::IoEnable::COM_A::SET.value
            | lpc::IoEnable::LPT::SET.value
            | lpc::IoEnable::FDD::SET.value
            | lpc::IoEnable::GAME_LOW::SET.value
            | lpc::IoEnable::GAME_HIGH::SET.value
            | lpc::IoEnable::KBC::SET.value
            | lpc::IoEnable::EC::SET.value
            | lpc::IoEnable::SUPERIO_2E::SET.value
            | lpc::IoEnable::EC_4E::SET.value,
        // Assumed EC windows carried over from ADL RVP (verified booting on riddler).
        generic_io: &[
            LpcGenericIoDecode {
                base: 0x800,
                size: 0x100,
            },
            LpcGenericIoDecode {
                base: 0x200,
                size: 0x10,
            },
            LpcGenericIoDecode {
                base: 0x900,
                size: 0x100,
            },
        ],
        generic_memory: None,
    },
};

static PLATFORM: Config<RaptorLakeS> = Config::new(&NORTHBRIDGE, &SOUTHBRIDGE, 32);

impl IntelBoardFacts for Board {
    type Platform = RaptorLakeSPchS;
    const CONFIG: &'static Config<RaptorLakeS> = &PLATFORM;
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
