// SPDX-License-Identifier: MIT OR Apache-2.0
//! The board's PCIe wiring as FSP-M takes it: tables of entries it reads by
//! address, with the numbering of coreboot's `FspmUpd.h`.

pub use super::upd::fspm::{
    UpdIioBifurcationDataEntry as IouLanes, UpdPchPciePort as PchPort, UpdPciPortConfig as IioPort,
};

/// How the 16 lanes of a PCIe block are divided, from port A.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum Split {
    X4X4X4X4 = 0,
    X8X4X4 = 1,
    X4X4X8 = 2,
    X8X8 = 3,
    X16 = 4,
}

impl IouLanes {
    /// Block `number` (1 to 3) of the first socket. The FSP applies an entry
    /// for the second socket to the first as well (seen on a Tioga Pass), so
    /// there is no way to ask for one.
    #[must_use]
    pub const fn new(number: u8, split: Split) -> Self {
        assert!(number >= 1 && number <= 3);
        Self {
            socket: 0,
            iou_number: number - 1,
            bifurcation: split as u8,
        }
    }
}

impl IioPort {
    /// Port `letter` (`b'A'` to `b'D'`) of the PCIe block `number` (1 to 5)
    /// of the first socket, at the speed the link trains to.
    #[must_use]
    pub const fn new(number: u8, letter: u8, hidden: bool) -> Self {
        assert!(number >= 1 && number <= 5 && letter >= b'A' && letter <= b'D');
        Self {
            port_index: 1 + (number as u32 - 1) * 4 + (letter - b'A') as u32,
            hide_port: hidden as u8,
            de_emphasis: 0,
            port_link_speed: 0,
            max_payload: 0,
            // Presets negotiated by the link.
            dfx_dn_tx_preset: 0xff,
            dfx_rx_preset: 0xff,
            dfx_up_tx_preset: 0xff,
            sris: 0,
            pcie_common_clock: 0,
            // Transparent bridge; the sizes below are the FSP's defaults for
            // the non-transparent mode.
            ntb_ppd: 0,
            ntb_split_bar: 0,
            ntb_bar_size_p_bar23: 0x16,
            ntb_bar_size_p_bar4: 0x16,
            ntb_bar_size_p_bar5: 0x16,
            ntb_bar_size_p_bar45: 0x16,
            ntb_bar_size_s_bar23: 0x16,
            ntb_bar_size_s_bar4: 0x16,
            ntb_bar_size_s_bar5: 0x16,
            ntb_bar_size_s_bar45: 0x16,
            ntb_s_bar01_prefetch: 0,
            ntb_xlink_ctl_override: 3,
        }
    }
}

impl PchPort {
    /// PCH root port `index`, from 0, at the speed the link trains to.
    #[must_use]
    pub const fn new(index: u8) -> Self {
        Self {
            port_index: index,
            force_enable: 0,
            port_link_speed: 0,
        }
    }
}
