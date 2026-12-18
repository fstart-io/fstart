// SPDX-License-Identifier: MIT OR Apache-2.0
//! What the lotus adds to the tables: the Framework EC under the eSPI
//! bridge, its s2idle and sleep notifications, the I2C HID devices and the
//! EC's UCSI mailbox.
//!
//! The EC is a ChromeEC fork ([`EC`]): its ACPI EC at 0x62/0x66 raises
//! its SCI on GPIO 7, GEVENT 11, GPE 0x0B (the vendor's `EC0._GPE`, EC
//! `CONFIG_PLATFORM_EC_SCI_GPIO`), its memory map is at 0xE00, and the
//! Framework fields above it at 0xF00 (`customized_shared_memory.h`). No
//! AML here calls ALIB: coreboot's lotus port does from `EC0._REG` and
//! aborts it on a missing `\_SB.ALIB`, which leaves the EC in its pre-OS
//! mode.
extern crate alloc;

use alloc::{vec, vec::Vec};
use fstart_acpi::{
    Aml, AmlError, acpi_dsl,
    aml::{Arg, Method, MethodCall, Path},
    aml_linker::{device_vec, scope_vec},
};
use fstart_driver_amd::fch::{
    aml::FchAcpi,
    gpio::{Pad, Pull, Trigger},
};
use fstart_driver_chromeec::acpi::{Ec, Host};
use fstart_platform_amd::board::i2c::{Device as I2cDevice, GpioInterrupt};
use fstart_platform_amd::phoenix::I2cBus;

/// The EC as the vendor's DSDT and coreboot's lotus port describe it,
/// waking on its SCI. Keyboard and touchpad are USB and I2C: no 8042, no
/// MKBP, no PD device of ChromeOS's (the PD controllers are the EC's, seen
/// through UCSI).
pub const EC: Ec = Ec {
    host: Host::Framework,
    sci_gpe: SCI_GEVENT,
    wake_gpe: Some(SCI_GEVENT),
    mkbp: false,
    pd: false,
    tablet_mode: false,
    keyboard_backlight: false,
};

/// GEVENT (and GPE) of the EC's SCI line, GPIO 7.
const SCI_GEVENT: u8 = 11;

/// The EC's SCI line as a level-low SCI source, GEVENT 11 to GPE 0x0B,
/// with the vendor pad's pull-up (CPM setting 0x08A2).
pub static SCI_PADS: [Pad; 1] = [Pad::sci(7, Pull::Up, Trigger::LevelLow)];

/// The I2C HID devices, as the vendor's DSDT and coreboot's lotus port
/// have them: the EC's sensor hub on I2C0 and the touchpad on I2C3, both
/// interrupting level-low.
pub static I2C: [I2cBus; 2] = [
    I2cBus {
        controller: 0,
        speed_hz: 400_000,
        devices: &[I2cDevice {
            name: "ECSH",
            ids: &["FRMW0003", "PNP0C50"],
            uid: 5,
            address: 0x51,
            interrupt: Some(GpioInterrupt::Level {
                pin: 84,
                active_low: true,
            }),
            hid_descriptor_register: Some(0x55),
        }],
    },
    I2cBus {
        controller: 3,
        speed_hz: 400_000,
        devices: &[I2cDevice {
            name: "TPAD",
            ids: &["PIXA3854", "PNP0C50"],
            uid: 6,
            address: 0x2c,
            interrupt: Some(GpioInterrupt::Level {
                pin: 8,
                active_low: true,
            }),
            hid_descriptor_register: Some(0x20),
        }],
    },
];

/// What the FCH reads back on the unit for the SoC's devices, for the host
/// checks: UART0, I2C0 and I2C3 running on IRQs of their own, the GPIO
/// controller on IRQ 7.
pub fn fch_baseline() -> FchAcpi {
    use fstart_driver_amd::fch::aml::{I2c, Uart};
    FchAcpi {
        uarts: [Uart { index: 0, irq: 3 }].into_iter().collect(),
        i2c: [I2c { index: 0, irq: 10 }, I2c { index: 3, irq: 6 }]
            .into_iter()
            .collect(),
        gpio_irq: Some(7),
        ..Default::default()
    }
}

/// I/O the FCH forwards to the EC over eSPI: its ACPI EC, the ChromeEC
/// host command ports, the memory map and the Framework fields.
const EC_IO: [(u16, u16); 5] = [
    (0x62, 1),
    (0x66, 1),
    (0x200, 8),
    (0x800, 0x100),
    (FRAMEWORK_MEMMAP, 0x200),
];

/// The EC's memory map, then at +0x100 the Framework fields.
const FRAMEWORK_MEMMAP: u16 = Host::Framework.memmap();

/// The lotus's tables: the EC (with what [`framework`] adds to it) below
/// the eSPI bridge, `\_SB.MS0X` for the SoC's PEP, the UCSI device on
/// `mailbox`, a reserved 4 KiB page, and `\_PTS`/`\_WAK`.
pub fn acpi(mailbox: u32) -> Result<fstart_platform_amd::acpi::Board, AmlError> {
    let mut lpc_aml = EC.lpc_aml()?;
    lpc_aml.extend(framework()?);
    let mut sb_aml = modern_standby()?;
    sb_aml.extend(ucsi(mailbox)?);
    sb_aml.extend(sleep()?);
    Ok(fstart_platform_amd::acpi::Board {
        lpc_aml,
        sb_aml,
        peripheral_io: EC_IO.to_vec(),
        ..Default::default()
    })
}

/// Into `EC0`: the Framework fields, ACPI-driver-ready on `_REG` (the EC
/// then raises SCIs instead of pressing the power button itself), the
/// power button (`_Q03`), UCSI events (`_Q3B`) and the s2idle
/// notifications for `\_SB.MS0X`.
fn framework() -> Result<Vec<u8>, AmlError> {
    let fields = u64::from(FRAMEWORK_MEMMAP + 0x100);
    let mut body = Vec::new();
    acpi_dsl! {
        OperationRegion("FWMM", SystemIO, #{word fields}, 0x100u32);
        Field("FWMM", ByteAcc, NoLock, Preserve) {
            // SYSTEM_FLAGS: ACPI driver ready, -, UCSI event.
            ADRD, 1,
            , 1,
            UCEV, 1,
            Offset(0x01),
            // POWER_STATE: S0ix entry and resume.
            , 6,
            S0IE, 1,
            S0IR, 1,
            Offset(0x12),
            UVER, 16,
            UCCI, 32,
            UCTL, 64,
            Offset(0x20),
            UMGI, 128,
            Offset(0x30),
            UMGO, 128,
        }
        Method("_REG", 2, NotSerialized) {
            If ((Arg0 == 3u8) && (Arg1 == 1u8)) { ADRD = 1u8; }
        }
        // ACPI driver ready, for `\_PTS` and `\_WAK`.
        Method("ADRS", 1, Serialized) { ADRD = Arg0; }
        Device("PWRB") {
            Name("_HID", EisaId("PNP0C0C"));
            Name("_UID", 1u8);
        }
        Method("_Q03", 0, NotSerialized) { Notify(PWRB, 0x80u8); }
        Method("_Q3B", 0, NotSerialized) { Notify(#{const "\\_SB.UBTC"}, 0x80u8); }
        // Modern Standby entry: the EC changes its power state after the
        // vendor's 210 ms; exit.
        Method("MS0X", 1, Serialized) {
            If (Arg0) {
                S0IE = 1u8;
                Sleep(210u32);
            } Else {
                S0IR = 1u8;
            }
        }
        Device("FWIO") {
            Name("_HID", EisaId("PNP0C02"));
            Name("_UID", 5u8);
            Name("_CRS", ResourceTemplate {
                IO(#{word fields}, #{word fields}, 1u8, 0xFFu8);
            });
        }
    }
    .emit(&mut body)?;
    scope_vec("EC0_", &body)
}

/// `\_SB.MS0X`, the hook the SoC's PEP calls on Modern Standby entry (1)
/// and exit (0): the EC's.
fn modern_standby() -> Result<Vec<u8>, AmlError> {
    let argument = Arg(0);
    let call = MethodCall::new(Path::new("\\_SB_.PCI0.LPCB.EC0_.MS0X"), vec![&argument]);
    let mut aml = Vec::new();
    Method::new("MS0X".into(), 1, true, vec![&call]).to_aml_bytes(&mut aml);
    Ok(aml)
}

/// The UCSI device (`USBC000`, Linux `ucsi_acpi`) on the 4 KiB `mailbox`:
/// the OS writes CONTROL and MESSAGE_OUT there and calls `_DSM` 1, which
/// copies them to the EC and flags the command (UCSI_EVENT); `_DSM` 2
/// copies the EC's VERSION, CCI and MESSAGE_IN back. The EC raises
/// `_Q3B` when it has an answer.
fn ucsi(mailbox: u32) -> Result<Vec<u8>, AmlError> {
    let mailbox = u64::from(mailbox);
    let mut body = Vec::new();
    acpi_dsl! {
        Name("_HID", "USBC000");
        Name("_CID", EisaId("PNP0CA0"));
        Name("_UID", 0u8);
        Name("_DDN", "USB Type C");
        Name("_CRS", ResourceTemplate {
            Memory32Fixed(ReadWrite, #{dword mailbox}, 0x1000u32);
        });
        OperationRegion("UBOX", SystemMemory, #{dword mailbox}, 0x30u32);
        Field("UBOX", ByteAcc, NoLock, Preserve) {
            VER, 16,
            RSV, 16,
            CCI, 32,
            CTL, 64,
            MGI, 128,
            MGO, 128,
        }
        Method("_STA", 0, NotSerialized) { Return(0x0Fu8); }
        Method("_DSM", 4, Serialized) {
            If (Arg0 == ToUUID("6f8398c2-7ca4-11e4-ad36-631042b5008f")) {
                If (Arg2 == 0u8) { Return(Buffer(0x07u8)); }
                If (Arg2 == 1u8) {
                    Store(MGO, ^^PCI0.LPCB.EC0.UMGO);
                    Store(CTL, ^^PCI0.LPCB.EC0.UCTL);
                    Store(1u8, ^^PCI0.LPCB.EC0.UCEV);
                    Return(0u8);
                }
                If (Arg2 == 2u8) {
                    VER = ^^PCI0.LPCB.EC0.UVER;
                    MGI = ^^PCI0.LPCB.EC0.UMGI;
                    CCI = ^^PCI0.LPCB.EC0.UCCI;
                    Return(0u8);
                }
            }
            Return(Buffer(0x00u8));
        }
    }
    .emit(&mut body)?;
    device_vec("UBTC", &body)
}

/// `\_PTS` and `\_WAK`: before S4/S5 the EC goes back to its pre-OS mode,
/// in which the power button powers on the system itself; after it the
/// OS has it again (coreboot's `framework/common/ec.asl`).
fn sleep() -> Result<Vec<u8>, AmlError> {
    use fstart_acpi::aml::{If, Package, Return};
    let ready =
        |value: &'static u8| MethodCall::new(Path::new("\\_SB_.PCI0.LPCB.EC0_.ADRS"), vec![value]);
    let (off, on) = (ready(&0), ready(&1));
    let mut body = Vec::new();
    let leaving = If::new(&Arg(0), vec![&off]);
    Method::new("_PTS".into(), 1, false, vec![&leaving]).to_aml_bytes(&mut body);
    let back = If::new(&Arg(0), vec![&on]);
    let result = Package::new(vec![&0u8, &0u8]);
    let done = Return::new(&result);
    Method::new("_WAK".into(), 1, false, vec![&back, &done]).to_aml_bytes(&mut body);
    scope_vec("\\", &body)
}
