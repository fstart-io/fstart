// SPDX-License-Identifier: MIT OR Apache-2.0
//! The lotus's FCH devices: the EC's eSPI link, the ACPI I/O, the I2C
//! controllers and the USB policy.
use fstart_driver_amd::fch::{
    acpimmio::AcpiPorts,
    espi::{Alert, Config, Frequency, IoRange, Mode},
    tacoma::{
        reset::AcpiIo,
        usb::{
            Policy, Router, Usb2Phy, Usb2Port, Usb3Phy, Usb3Port, Usb4, Usb4Mode, Usb4Port,
            UsbComboMode, Xhci0, Xhci0ComboMode, Xhci1,
        },
    },
};

/// The ACPI I/O as the vendor firmware has it: the blocks at 400h, the SMI
/// command port at B0h.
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

/// The EC's I/O: ACPI EC 62h/66h, host commands 200h-207h and the packet
/// at 800h, the memory map at E00h with Framework's at F00h. Port 80 goes
/// to the EC, which shows POST codes on its LEDs; 60h/64h don't (the EC has
/// no 8042 interface).
/// The link: quad I/O at 16 MHz, CRC, open-drain alert, the peripheral and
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

/// The USB 2.0 PHY tuning of HC0's ports 1-3, which the others start
/// from: the vendor firmware's.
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
/// HC0's port 0, and the second USB4 port's (JUSBC6).
const USB2_HIGH_VREF: Usb2Phy = Usb2Phy {
    compdistune: 2,
    txpreempamptune: 3,
    txvreftune: 6,
    ..USB2
};
/// The first USB4 port's (JUSBC1).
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

/// A USB 2.0 port of HC0 or HC1, tuned.
const fn usb2(tuning: Usb2Phy) -> Option<Usb2Port> {
    Some(Usb2Port {
        tuning: Some(tuning),
        oc: None,
    })
}
/// A SuperSpeed port of HC0 or HC1, tuned.
const SUPERSPEED: Option<Usb3Port> = Some(Usb3Port {
    tuning: Some(USB3),
    oc: None,
});
/// A USB4 port whose PD controller interrupts, with P4 power gating and
/// its USB 2.0 port tuned.
const fn usb4(tuning: Usb2Phy) -> Option<Usb4> {
    Some(Usb4 {
        usb2: Usb2Port {
            tuning: Some(tuning),
            oc: None,
        },
        pd_interrupt: true,
        mode: Usb4Mode::Usb {
            mode: UsbComboMode::UsbC,
            port: Usb4Port {
                oc: None,
                router: Some(Router {
                    p4_power_gating: true,
                }),
            },
        },
    })
}

/// Every controller, USB4 port and port on, each port's PHY tuned, no
/// over-current input but the inputs' polarity active low; the PD
/// controllers interrupt for HC0's USB-C port and for both USB4 ports.
pub const USB: Policy = Policy {
    xhci0: Some(Xhci0 {
        usb2: [
            usb2(USB2_HIGH_VREF),
            usb2(USB2),
            usb2(USB2),
            usb2(USB2),
            usb2(Usb2Phy {
                txpreempamptune: 3,
                ..USB2
            }),
        ],
        combo_phy: Xhci0ComboMode::Usb {
            mode: UsbComboMode::UsbC,
            port: SUPERSPEED,
        },
        usb3: SUPERSPEED,
        pd_interrupt: true,
    }),
    xhci1: Some(Xhci1 {
        usb2: usb2(Usb2Phy {
            txpreempamptune: 2,
            ..USB2
        }),
        usb3: SUPERSPEED,
    }),
    usb4: [usb4(USB2_USB4_P6), usb4(USB2_HIGH_VREF)],
    over_current_low: true,
};
