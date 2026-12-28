// SPDX-License-Identifier: MIT OR Apache-2.0
//! OCP Tioga Pass: two Skylake-SP sockets, a C621 PCH and an AST2500 BMC.
//! Wiring from coreboot's `mainboard/ocp/tiogapass`.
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
    skylake_sp::{
        self,
        iio::{IioPort, IouLanes, PchPort, Split},
    },
    southbridge::lpc::LpcGenericIoDecode,
    sunrise_point::{lpc, pmc::AfterPowerLoss},
};
use fstart_driver_uart::ns16550::{AccessMode, Ns16550Config};
use fstart_platform_intel::{
    facts::{BoardFacts, IntelBoardFacts},
    skylake_sp::{Config, SkylakeSpLewisburg},
};

pub struct Board;

/// The descriptor and ME share the lower half with an unused hole; the BIOS
/// has the upper 16 MiB.
const FLASH: IntelIfdFlashLayout = {
    let descriptor = Region {
        kind: Kind::Descriptor,
        offset: 0,
        size: 0x1000,
    };
    IntelIfdFlashLayout::new(
        ConstVec::new(descriptor)
            .push(descriptor)
            .push(Region {
                kind: Kind::Me,
                offset: 0x1000,
                size: 0xa2_3000,
            })
            .push(Region {
                kind: Kind::Bios,
                offset: 0x100_0000,
                size: 0x100_0000,
            }),
    )
};

/// The BMC's virtual UART, which OpenBMC sets up and shows as the host's
/// console. (coreboot uses the BMC's Super I/O UART 2 at 0x2f8, for BMC
/// firmware that takes serial-over-LAN from there.)
const CONSOLE_BASE: u16 = 0x3f8;

static NORTHBRIDGE: skylake_sp::Config = skylake_sp::Config {
    ecam_base: 0x8000_0000,
    vtd: true,
    hyper_threading: true,
    lanes: &[
        IouLanes::new(1, Split::X8X8),
        IouLanes::new(2, Split::X16),
        IouLanes::new(3, Split::X16),
    ],
    iio_ports: &[
        IioPort::new(1, b'A', false),
        IioPort::new(1, b'B', true),
        IioPort::new(1, b'C', true),
        IioPort::new(1, b'D', true),
        IioPort::new(2, b'A', false),
        IioPort::new(2, b'B', true),
        IioPort::new(2, b'C', true),
        IioPort::new(2, b'D', true),
        IioPort::new(3, b'A', false),
        IioPort::new(3, b'B', true),
        IioPort::new(3, b'C', false),
        IioPort::new(3, b'D', true),
    ],
    pch_ports: &[PchPort::new(0), PchPort::new(4), PchPort::new(5)],
    // The single-sided board; the double-sided one has two.
    dimms_per_channel: 1,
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
    max_cpus: 80,
    memory_slots: &[
        "DIMM A0", "DIMM A1", "DIMM A2", "DIMM A3", "DIMM A4", "DIMM A5", //
        "DIMM B0", "DIMM B1", "DIMM B2", "DIMM B3", "DIMM B4", "DIMM B5",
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
        baud_rate: 57_600,
    }
}
