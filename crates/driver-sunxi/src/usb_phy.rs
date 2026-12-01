//! Allwinner sunxi USB host PHY & controller glue (H3/H5).
//!
//! Ungates EHCI/OHCI clocks and resets, releases USB PHY resets, clears
//! `PHY_CTL_H3_SIDDQ`, and enables AHB/ULPI passby so the EHCI/OHCI host
//! controllers can be driven as standard MMIO `generic-ehci` / `generic-ohci`.
//!
//! Reference: U-Boot `drivers/phy/allwinner/phy-sun4i-usb.c`.

use fstart_core::mmio::MmioReadWrite;
use tock_registers::interfaces::{ReadWriteable, Readable, Writeable};
use tock_registers::{register_bitfields, register_structs};

use crate::ccu_regs::SunxiH3CcuRegs;
use crate::h3_ccu::H3_CCU_BASE;

/// H3/H5 USB host controller MMIO base addresses (ports 1..=3).
pub const H3_EHCI_BASES: [u64; 3] = [0x01c1_b000, 0x01c1_c000, 0x01c1_d000];
pub const H3_OHCI_BASES: [u64; 3] = [0x01c1_b400, 0x01c1_c400, 0x01c1_d400];
const H3_USB_PMU_BASES: [u64; 3] = [0x01c1_b800, 0x01c1_c800, 0x01c1_d800];
/// H3/H5 shared USB PHY control register (`phy_ctrl + REG_PHYCTL_A33`).
const H3_USB_PHYCTL_ADDR: usize = 0x01c1_9400 + 0x10;

/// Bit-bang a PHY tuning register on H3/H5 (matches U-Boot `sun4i_usb_phy_write`).
fn write_h3_phy_reg(phy_id: usize, addr: u32, mut data: u32, len: u32) {
    let usbc_bit: u8 = 1u8 << (phy_id * 2);
    let phyctl32 = H3_USB_PHYCTL_ADDR as *mut u32;
    let phyctl8 = H3_USB_PHYCTL_ADDR as *mut u8;
    // SAFETY: Fixed H3/H5 USB PHY control MMIO register (clocked by USBPHY).
    unsafe {
        fstart_core::mmio::write32(phyctl32, 0);
        for i in 0..len {
            let mut temp = fstart_core::mmio::read32(phyctl32);
            temp &= !(0xff << 8);
            temp |= (addr + i) << 8;
            fstart_core::mmio::write32(phyctl32, temp);

            let mut b = fstart_core::mmio::read8(phyctl8);
            if data & 1 != 0 {
                b |= 1 << 7; // PHYCTL_DATA
            } else {
                b &= !(1 << 7);
            }
            b &= !usbc_bit;
            fstart_core::mmio::write8(phyctl8, b);

            let b = fstart_core::mmio::read8(phyctl8) | usbc_bit;
            fstart_core::mmio::write8(phyctl8, b);

            let b = fstart_core::mmio::read8(phyctl8) & !usbc_bit;
            fstart_core::mmio::write8(phyctl8, b);

            data >>= 1;
        }
    }
}

register_bitfields![u32,
    /// USB HCI PMU IRQ / AHB passby control (offset 0x00, 32-bit).
    PMU_IRQ_ENABLE [
        ULPI_BYPASS_EN OFFSET(0) NUMBITS(1) [],
        AHB_INCRX_ALIGN_EN OFFSET(8) NUMBITS(1) [],
        AHB_INCR4_BURST_EN OFFSET(9) NUMBITS(1) [],
        AHB_INCR8_EN OFFSET(10) NUMBITS(1) []
    ],
    /// USB HCI PHY control register (offset 0x10, 32-bit).
    HCI_PHY_CTL [
        /// H3/H5 SIDDQ power-down bit (clear to power on PHY).
        H3_SIDDQ OFFSET(1) NUMBITS(1) []
    ]
];

register_structs! {
    /// Per-port USB HCI PMU register block (base `0x01c1_a800 + port * 0x1000`).
    SunxiUsbPmuRegs {
        (0x00 => pmu_irq_enable: MmioReadWrite<u32, PMU_IRQ_ENABLE::Register>),
        (0x04 => _res0: [u8; 0x0c]),
        (0x10 => hci_phy_ctl: MmioReadWrite<u32, HCI_PHY_CTL::Register>),
        (0x14 => @END),
    }
}

/// Enable H3/H5 USB host ports 1, 2, and 3 (the 3 full-size USB-A ports on
/// Orange Pi PC2). Port 0 (micro-USB OTG) is left untouched so FEL/OTG isn't
/// disturbed.
pub fn init_h3_host_ports() {
    // SAFETY: Fixed H3/H5 CCU MMIO block.
    let ccu = unsafe { &*(H3_CCU_BASE as *const SunxiH3CcuRegs) };

    // Ungate & deassert resets for EHCI1..3 (bits 25..27) and OHCI1..3 (bits 29..31).
    const EHCI_OHCI_1_3_MASK: u32 = (0b111 << 25) | (0b111 << 29);
    ccu.bus_gate0.set(ccu.bus_gate0.get() | EHCI_OHCI_1_3_MASK);
    ccu.bus_reset0
        .set(ccu.bus_reset0.get() | EHCI_OHCI_1_3_MASK);

    // Release USBPHY1..3 resets (bits 1..3), gate USBPHY1..3 (bits 9..11),
    // and gate OHCI1..3 12M/48M clocks (bits 17..19).
    const USB_CLK_1_3_MASK: u32 = (0b111 << 1) | (0b111 << 9) | (0b111 << 17);
    ccu.usb_clk_cfg
        .set(ccu.usb_clk_cfg.get() | USB_CLK_1_3_MASK);

    fstart_arch::udelay(100);

    for (idx, &pmu_base) in H3_USB_PMU_BASES.iter().enumerate() {
        let phy_id = idx + 1;
        // SAFETY: Fixed H3/H5 per-port USB PMU MMIO block.
        let pmu = unsafe { &*(pmu_base as *const SunxiUsbPmuRegs) };
        pmu.hci_phy_ctl.modify(HCI_PHY_CTL::H3_SIDDQ::CLEAR);
        // Tune TX amplitude (magnitude | rate, 5 bits) and disconnect threshold (3, 2 bits).
        write_h3_phy_reg(phy_id, 0x20, (1 << 4) | (1 << 2), 5);
        write_h3_phy_reg(phy_id, 0x2a, 3, 2);
        pmu.pmu_irq_enable.modify(
            PMU_IRQ_ENABLE::ULPI_BYPASS_EN::SET
                + PMU_IRQ_ENABLE::AHB_INCRX_ALIGN_EN::SET
                + PMU_IRQ_ENABLE::AHB_INCR4_BURST_EN::SET
                + PMU_IRQ_ENABLE::AHB_INCR8_EN::SET,
        );
    }
}
