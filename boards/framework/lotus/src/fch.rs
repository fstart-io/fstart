// SPDX-License-Identifier: MIT OR Apache-2.0
//! The lotus's FCH devices: the EC's eSPI link, the ACPI I/O, the I2C
//! controllers and the USB policy.
use fstart_driver_amd::fch::{
    acpimmio::AcpiPorts,
    espi::{Alert, Config, Frequency, IoRange, Mode},
    tacoma::{
        reset::AcpiIo,
        usb::{Phy, Policy, Usb2Phy, Usb3Phy, Usb4},
    },
};

/// The Framework BIOS's ACPI I/O (FADT; `silicon-pei/opus` §4.1): the
/// blocks at 400h, the SMI command port at B0h.
pub const ACPI: AcpiIo = AcpiIo {
    ports: AcpiPorts {
        event: 0x400,
        control: 0x404,
        timer: 0x408,
        gpe: 0x420,
    },
    cpu_control: 0x410,
    smi_command: 0xb0,
};

/// The EC's I/O (DSDT `EC0._CRS`, Linux `cros_ec_lpc`'s Framework quirk,
/// the EC's `ESPI_PERIPHERAL_ACPI_SHM_REGION_PORT_NUM`): ACPI EC 62h/66h,
/// host commands 200h-207h and the packet at 800h, the memory map at E00h
/// with Framework's at F00h. Port 80 goes to the EC, which shows POST
/// codes on its LEDs; 60h/64h don't (`CONFIG_ESPI_PERIPHERAL_8042_KBC=n`).
/// The link as coreboot's lotus devicetree (CB:89634) sets it up on unit
/// 516: quad I/O at 16 MHz, CRC, open-drain alert, the peripheral and
/// virtual wire channels.
pub const ESPI: Config = Config {
    // S0i3 resume rewrites window 0 to COM1. Match the APCB: EC memory
    // in slots 2/3, ACPI data and command in 4/5, host commands in 6/7.
    // Losing the 0x66 decode leaves UCSI completions pending at GPE 11.
    first_io_window: 2,
    io: &[
        IoRange {
            base: 0xe00,
            size: 0x200,
        },
        IoRange {
            base: 0x62,
            size: 2,
        },
        IoRange {
            base: 0x66,
            size: 2,
        },
        IoRange {
            base: 0x200,
            size: 8,
        },
        IoRange {
            base: 0x800,
            size: 0x100,
        },
    ],
    port80: true,
    keyboard: false,
    superio: false,
    mode: Mode::Quad,
    frequency: Frequency::Mhz16,
    alert: Alert::OpenDrain,
    crc: true,
    peripheral: true,
    virtual_wire: true,
    oob: false,
    flash: false,
    subtractive: false,
    // IRQ1 level high.
    irq_polarity: 0,
};

/// I2C0 (EC light sensor, HID at 51h), I2C1 (touchscreen, not fitted)
/// and I2C3 (touchpad, 2Ch), as coreboot's lotus devicetree enables them.
pub const I2C: u32 = 1 << 5 | 1 << 6 | 1 << 8;

/// Base USB2 PHY tuning from the Framework 16 4.05 firmware's
/// `FCH_USB_OEM_PLATFORM_TABLE` (ports 1-3).
const USB2: Usb2Phy = Usb2Phy {
    compdistune: 1,
    pllbtune: 1,
    pllitune: 0,
    pllptune: 0xc,
    sqrxtune: 2,
    txfslstune: 1,
    txpreempamptune: 1,
    txpreemppulsetune: 0,
    txrisetune: 1,
    txvreftune: 3,
    txhsxvtune: 3,
    txrestune: 2,
};
/// Port 0 and USB4 port 7 (JUSBC6).
const USB2_HIGH_VREF: Usb2Phy = Usb2Phy {
    compdistune: 2,
    txpreempamptune: 3,
    txvreftune: 6,
    ..USB2
};
/// USB4 port 6 (JUSBC1).
const USB2_USB4_P6: Usb2Phy = Usb2Phy {
    compdistune: 3,
    txpreempamptune: 3,
    txvreftune: 6,
    ..USB2
};
const USB3: Usb3Phy = Usb3Phy {
    tx_term_ctrl: 2,
    rx_term_ctrl: 2,
    tx_vboost_lvl_en: false,
    tx_vboost_lvl: 5,
};

/// Every controller and router on; per-port PHY tuning from the Framework
/// 16 4.05 firmware (`FCH_USB_OEM_PLATFORM_TABLE`, version 0x0f.0x01); the
/// PD controllers interrupt for HC0 and both USB4 PHYs (Framework's PCD
/// default 0Dh, `typec-display/opus` §4).
pub const USB: Policy = Policy {
    over_current_low: true,
    usb4: [Usb4 {
        p4_power_gating: true,
        ..Usb4::DEFAULT
    }; 2],
    pd_interrupt: 0x0d,
    phy: Some(Phy {
        usb2: [
            USB2_HIGH_VREF,
            USB2,
            USB2,
            USB2,
            Usb2Phy {
                txpreempamptune: 3,
                ..USB2
            },
            Usb2Phy {
                txpreempamptune: 2,
                ..USB2
            },
            USB2_USB4_P6,
            USB2_HIGH_VREF,
        ],
        usb3: [USB3; 3],
        combo: [0; 3],
    }),
    ..Policy::DEFAULT
};
