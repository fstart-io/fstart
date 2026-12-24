// @generated from the SP3 analysis's
// reports/nbio-smu-contracts.json (ssp.*, gn.*; fuse table from the Milan donor). Do not edit.
// Each line: record VA in the donor table, register name when known.


pub mod rome {
    use crate::nbio::table::{Cmp, Entry, Knob};

    /// `ssp.socket`: 126 records. First NBIO of each socket, with quadrant 0 (absolute addresses for all four).
    ///
    /// rome-s8030-v404 AmdNbioBaseSspPei a67a75d2-ccce-49c1-1bcd-61c310527e89, PE sha256 3fbb3004059d7868…,
    /// table VA 0xffdf8588, observed bytes.
    pub static SOCKET: &[Entry] = &[
        Entry::rmw(0x10134200, 0x10000000, 0x00000000), // ffdf8588 NBIO0.NBIF0.DEV0.F1::NBIF_FUNC_STRAP0
        Entry::rmw(0x1013a008, 0x00000002, 0x00000000), // ffdf8596 NBIO0.NBIF0::NBIF_INTR_LINE_EN
        Entry::rmw(0x10534800, 0x10000000, 0x00000000), // ffdf85a4 NBIO0.NBIF1.DEV0.F4::NBIF_FUNC_STRAP0
        Entry::rmw(0x1053a008, 0x00000010, 0x00000000), // ffdf85b2 NBIO0.NBIF1::NBIF_INTR_LINE_EN
        Entry::rmw(0x10534200, 0x10000000, 0x00000000), // ffdf85c0 NBIO0.NBIF1.DEV0.F1::NBIF_FUNC_STRAP0
        Entry::rmw(0x1053a008, 0x00000002, 0x00000000), // ffdf85ce NBIO0.NBIF1::NBIF_INTR_LINE_EN
        Entry::rmw(0x10134400, 0x10000000, 0x10000000).when(Knob::Ptdma, Cmp::Eq, 0x1), // ffdf85dc NBIO0.NBIF0.DEV0.F2::NBIF_FUNC_STRAP0 [PCD 0x106 PTDMA functions enable, default 0x1]
        Entry::rmw(0x10134400, 0x10000000, 0x00000000).when(Knob::Ptdma, Cmp::Eq, 0x0), // ffdf85f3 NBIO0.NBIF0.DEV0.F2::NBIF_FUNC_STRAP0 [PCD 0x106 PTDMA functions enable, default 0x1]
        Entry::rmw(0x10534400, 0x10000000, 0x10000000).when(Knob::Ptdma, Cmp::Eq, 0x1), // ffdf860a NBIO0.NBIF1.DEV0.F2::NBIF_FUNC_STRAP0 [PCD 0x106 PTDMA functions enable, default 0x1]
        Entry::rmw(0x10534400, 0x10000000, 0x00000000).when(Knob::Ptdma, Cmp::Eq, 0x0), // ffdf8621 NBIO0.NBIF1.DEV0.F2::NBIF_FUNC_STRAP0 [PCD 0x106 PTDMA functions enable, default 0x1]
        Entry::rmw(0x10234400, 0x10000000, 0x10000000).when(Knob::Ptdma, Cmp::Eq, 0x1), // ffdf8638 NBIO1.NBIF0.DEV0.F2::NBIF_FUNC_STRAP0 [PCD 0x106 PTDMA functions enable, default 0x1]
        Entry::rmw(0x10234400, 0x10000000, 0x00000000).when(Knob::Ptdma, Cmp::Eq, 0x0), // ffdf864f NBIO1.NBIF0.DEV0.F2::NBIF_FUNC_STRAP0 [PCD 0x106 PTDMA functions enable, default 0x1]
        Entry::rmw(0x10634400, 0x10000000, 0x10000000).when(Knob::Ptdma, Cmp::Eq, 0x1), // ffdf8666 NBIO1.NBIF1.DEV0.F2::NBIF_FUNC_STRAP0 [PCD 0x106 PTDMA functions enable, default 0x1]
        Entry::rmw(0x10634400, 0x10000000, 0x00000000).when(Knob::Ptdma, Cmp::Eq, 0x0), // ffdf867d NBIO1.NBIF1.DEV0.F2::NBIF_FUNC_STRAP0 [PCD 0x106 PTDMA functions enable, default 0x1]
        Entry::rmw(0x10334400, 0x10000000, 0x10000000).when(Knob::Ptdma, Cmp::Eq, 0x1), // ffdf8694 NBIO2.NBIF0.DEV0.F2::NBIF_FUNC_STRAP0 [PCD 0x106 PTDMA functions enable, default 0x1]
        Entry::rmw(0x10334400, 0x10000000, 0x00000000).when(Knob::Ptdma, Cmp::Eq, 0x0), // ffdf86ab NBIO2.NBIF0.DEV0.F2::NBIF_FUNC_STRAP0 [PCD 0x106 PTDMA functions enable, default 0x1]
        Entry::rmw(0x10734400, 0x10000000, 0x10000000).when(Knob::Ptdma, Cmp::Eq, 0x1), // ffdf86c2 NBIO2.NBIF1.DEV0.F2::NBIF_FUNC_STRAP0 [PCD 0x106 PTDMA functions enable, default 0x1]
        Entry::rmw(0x10734400, 0x10000000, 0x00000000).when(Knob::Ptdma, Cmp::Eq, 0x0), // ffdf86d9 NBIO2.NBIF1.DEV0.F2::NBIF_FUNC_STRAP0 [PCD 0x106 PTDMA functions enable, default 0x1]
        Entry::rmw(0x10434400, 0x10000000, 0x10000000).when(Knob::Ptdma, Cmp::Eq, 0x1), // ffdf86f0 NBIO3.NBIF0.DEV0.F2::NBIF_FUNC_STRAP0 [PCD 0x106 PTDMA functions enable, default 0x1]
        Entry::rmw(0x10434400, 0x10000000, 0x00000000).when(Knob::Ptdma, Cmp::Eq, 0x0), // ffdf8707 NBIO3.NBIF0.DEV0.F2::NBIF_FUNC_STRAP0 [PCD 0x106 PTDMA functions enable, default 0x1]
        Entry::rmw(0x10834400, 0x10000000, 0x10000000).when(Knob::Ptdma, Cmp::Eq, 0x1), // ffdf871e NBIO3.NBIF1.DEV0.F2::NBIF_FUNC_STRAP0 [PCD 0x106 PTDMA functions enable, default 0x1]
        Entry::rmw(0x10834400, 0x10000000, 0x00000000).when(Knob::Ptdma, Cmp::Eq, 0x0), // ffdf8735 NBIO3.NBIF1.DEV0.F2::NBIF_FUNC_STRAP0 [PCD 0x106 PTDMA functions enable, default 0x1]
        Entry::rmw(0x1053a008, 0x00000004, 0x00000004), // ffdf874c NBIO0.NBIF1::NBIF_INTR_LINE_EN
        Entry::rmw(0x1013a008, 0x00000004, 0x00000004), // ffdf875a NBIO0.NBIF0::NBIF_INTR_LINE_EN
        Entry::rmw(0x10534600, 0x10000000, 0x00000000), // ffdf8768 NBIO0.NBIF1.DEV0.F3::NBIF_FUNC_STRAP0
        Entry::rmw(0x1053a008, 0x00000008, 0x00000000), // ffdf8776 NBIO0.NBIF1::NBIF_INTR_LINE_EN
        Entry::rmw(0x10535000, 0x10000000, 0x00000000), // ffdf8784 NBIO0.NBIF1.DEV1.F0::NBIF_FUNC_STRAP0
        Entry::rmw(0x1053a008, 0x00000100, 0x00000000), // ffdf8792 NBIO0.NBIF1::NBIF_INTR_LINE_EN
        Entry::rmw(0x10536000, 0x10000000, 0x00000000), // ffdf87a0 NBIO0.NBIF1.DEV2.F0::NBIF_FUNC_STRAP0
        Entry::rmw(0x1053a008, 0x00010000, 0x00000000), // ffdf87ae NBIO0.NBIF1::NBIF_INTR_LINE_EN
        Entry::rmw(0x10934200, 0x10000000, 0x00000000), // ffdf87bc NBIO0.NBIF2.DEV0.F1::NBIF_FUNC_STRAP0
        Entry::rmw(0x1093a008, 0x00000002, 0x00000000), // ffdf87ca NBIO0.NBIF2::NBIF_INTR_LINE_EN
        Entry::rmw(0x10234200, 0x10000000, 0x00000000), // ffdf87d8 NBIO1.NBIF0.DEV0.F1::NBIF_FUNC_STRAP0
        Entry::rmw(0x1023a008, 0x00000002, 0x00000000), // ffdf87e6 NBIO1.NBIF0::NBIF_INTR_LINE_EN
        Entry::rmw(0x10634800, 0x10000000, 0x00000000), // ffdf87f4 NBIO1.NBIF1.DEV0.F4::NBIF_FUNC_STRAP0
        Entry::rmw(0x1063a008, 0x00000010, 0x00000000), // ffdf8802 NBIO1.NBIF1::NBIF_INTR_LINE_EN
        Entry::rmw(0x10634200, 0x10000000, 0x00000000), // ffdf8810 NBIO1.NBIF1.DEV0.F1::NBIF_FUNC_STRAP0
        Entry::rmw(0x1063a008, 0x00000002, 0x00000000), // ffdf881e NBIO1.NBIF1::NBIF_INTR_LINE_EN
        Entry::rmw(0x1063a008, 0x00000004, 0x00000004), // ffdf882c NBIO1.NBIF1::NBIF_INTR_LINE_EN
        Entry::rmw(0x1023a008, 0x00000004, 0x00000004), // ffdf883a NBIO1.NBIF0::NBIF_INTR_LINE_EN
        Entry::rmw(0x10634600, 0x10000000, 0x00000000), // ffdf8848 NBIO1.NBIF1.DEV0.F3::NBIF_FUNC_STRAP0
        Entry::rmw(0x1063a008, 0x00000008, 0x00000000), // ffdf8856 NBIO1.NBIF1::NBIF_INTR_LINE_EN
        Entry::rmw(0x10635000, 0x10000000, 0x10000000), // ffdf8864 NBIO1.NBIF1.DEV1.F0::NBIF_FUNC_STRAP0
        Entry::rmw(0x1063a008, 0x00000100, 0x00000100), // ffdf8872 NBIO1.NBIF1::NBIF_INTR_LINE_EN
        Entry::rmw(0x10636000, 0x10000000, 0x10000000), // ffdf8880 NBIO1.NBIF1.DEV2.F0::NBIF_FUNC_STRAP0
        Entry::rmw(0x1063a008, 0x00010000, 0x00010000), // ffdf888e NBIO1.NBIF1::NBIF_INTR_LINE_EN
        Entry::rmw(0x10a34200, 0x10000000, 0x00000000), // ffdf889c NBIO1.NBIF2.DEV0.F1::NBIF_FUNC_STRAP0
        Entry::rmw(0x10a3a008, 0x00000002, 0x00000000), // ffdf88aa NBIO1.NBIF2::NBIF_INTR_LINE_EN
        Entry::rmw(0x10334200, 0x10000000, 0x00000000), // ffdf88b8 NBIO2.NBIF0.DEV0.F1::NBIF_FUNC_STRAP0
        Entry::rmw(0x1033a008, 0x00000002, 0x00000000), // ffdf88c6 NBIO2.NBIF0::NBIF_INTR_LINE_EN
        Entry::rmw(0x10734800, 0x10000000, 0x10000000).when(Knob::HdAudio, Cmp::Eq, 0x1), // ffdf88d4 NBIO2.NBIF1.DEV0.F4::NBIF_FUNC_STRAP0 [PCD 0x105 HD audio (NBIO3 NBIF1 F4) enable, default 0x0]
        Entry::rmw(0x1073a008, 0x00000010, 0x00000010).when(Knob::HdAudio, Cmp::Eq, 0x1), // ffdf88eb NBIO2.NBIF1::NBIF_INTR_LINE_EN [PCD 0x105 HD audio (NBIO3 NBIF1 F4) enable, default 0x0]
        Entry::rmw(0x10734800, 0x10000000, 0x00000000).when(Knob::HdAudio, Cmp::Eq, 0x0), // ffdf8902 NBIO2.NBIF1.DEV0.F4::NBIF_FUNC_STRAP0 [PCD 0x105 HD audio (NBIO3 NBIF1 F4) enable, default 0x0]
        Entry::rmw(0x1073a008, 0x00000010, 0x00000000).when(Knob::HdAudio, Cmp::Eq, 0x0), // ffdf8919 NBIO2.NBIF1::NBIF_INTR_LINE_EN [PCD 0x105 HD audio (NBIO3 NBIF1 F4) enable, default 0x0]
        Entry::rmw(0x10734200, 0x10000000, 0x10000000), // ffdf8930 NBIO2.NBIF1.DEV0.F1::NBIF_FUNC_STRAP0
        Entry::rmw(0x1073a008, 0x00000002, 0x00000002), // ffdf893e NBIO2.NBIF1::NBIF_INTR_LINE_EN
        Entry::rmw(0x1073a008, 0x00000004, 0x00000004), // ffdf894c NBIO2.NBIF1::NBIF_INTR_LINE_EN
        Entry::rmw(0x1033a008, 0x00000004, 0x00000004), // ffdf895a NBIO2.NBIF0::NBIF_INTR_LINE_EN
        Entry::rmw(0x1073a008, 0x00000008, 0x00000008), // ffdf8968 NBIO2.NBIF1::NBIF_INTR_LINE_EN
        Entry::rmw(0x10735000, 0x10000000, 0x10000000), // ffdf8976 NBIO2.NBIF1.DEV1.F0::NBIF_FUNC_STRAP0
        Entry::rmw(0x1073a008, 0x00000100, 0x00000100), // ffdf8984 NBIO2.NBIF1::NBIF_INTR_LINE_EN
        Entry::rmw(0x10736000, 0x10000000, 0x10000000), // ffdf8992 NBIO2.NBIF1.DEV2.F0::NBIF_FUNC_STRAP0
        Entry::rmw(0x1073a008, 0x00010000, 0x00010000), // ffdf89a0 NBIO2.NBIF1::NBIF_INTR_LINE_EN
        Entry::rmw(0x10b34200, 0x10000000, 0x00000000), // ffdf89ae NBIO2.NBIF2.DEV0.F1::NBIF_FUNC_STRAP0
        Entry::rmw(0x10b3a008, 0x00000002, 0x00000000), // ffdf89bc NBIO2.NBIF2::NBIF_INTR_LINE_EN
        Entry::rmw(0x10434200, 0x10000000, 0x00000000), // ffdf89ca NBIO3.NBIF0.DEV0.F1::NBIF_FUNC_STRAP0
        Entry::rmw(0x1043a008, 0x00000002, 0x00000000), // ffdf89d8 NBIO3.NBIF0::NBIF_INTR_LINE_EN
        Entry::rmw(0x10834800, 0x10000000, 0x00000000), // ffdf89e6 NBIO3.NBIF1.DEV0.F4::NBIF_FUNC_STRAP0
        Entry::rmw(0x1083a008, 0x00000010, 0x00000000), // ffdf89f4 NBIO3.NBIF1::NBIF_INTR_LINE_EN
        Entry::rmw(0x10834200, 0x10000000, 0x00000000), // ffdf8a02 NBIO3.NBIF1.DEV0.F1::NBIF_FUNC_STRAP0
        Entry::rmw(0x1083a008, 0x00000002, 0x00000000), // ffdf8a10 NBIO3.NBIF1::NBIF_INTR_LINE_EN
        Entry::rmw(0x1083a008, 0x00000004, 0x00000004), // ffdf8a1e NBIO3.NBIF1::NBIF_INTR_LINE_EN
        Entry::rmw(0x1043a008, 0x00000004, 0x00000004), // ffdf8a2c NBIO3.NBIF0::NBIF_INTR_LINE_EN
        Entry::rmw(0x1083a008, 0x00000008, 0x00000008), // ffdf8a3a NBIO3.NBIF1::NBIF_INTR_LINE_EN
        Entry::rmw(0x10835000, 0x10000000, 0x00000000), // ffdf8a48 NBIO3.NBIF1.DEV1.F0::NBIF_FUNC_STRAP0
        Entry::rmw(0x1083a008, 0x00000100, 0x00000000), // ffdf8a56 NBIO3.NBIF1::NBIF_INTR_LINE_EN
        Entry::rmw(0x10836000, 0x10000000, 0x00000000), // ffdf8a64 NBIO3.NBIF1.DEV2.F0::NBIF_FUNC_STRAP0
        Entry::rmw(0x1083a008, 0x00010000, 0x00000000), // ffdf8a72 NBIO3.NBIF1::NBIF_INTR_LINE_EN
        Entry::rmw(0x10c34200, 0x10000000, 0x00000000), // ffdf8a80 NBIO3.NBIF2.DEV0.F1::NBIF_FUNC_STRAP0
        Entry::rmw(0x10c3a008, 0x00000002, 0x00000000), // ffdf8a8e NBIO3.NBIF2::NBIF_INTR_LINE_EN
        Entry::rmw(0x13c31004, 0x00000004, 0x00000004), // ffdf8a9c IOHC1.PCIE0::IOHCDEV_PCIE_BRIDGE_CTL[0]
        Entry::rmw(0x13c31404, 0x00000004, 0x00000004), // ffdf8aaa IOHC1.PCIE0::IOHCDEV_PCIE_BRIDGE_CTL[1]
        Entry::rmw(0x13d31004, 0x00000004, 0x00000004), // ffdf8ab8 IOHC2.PCIE0::IOHCDEV_PCIE_BRIDGE_CTL[0]
        Entry::rmw(0x13d31404, 0x00000004, 0x00000004), // ffdf8ac6 IOHC2.PCIE0::IOHCDEV_PCIE_BRIDGE_CTL[1]
        Entry::rmw(0x13e31004, 0x00000004, 0x00000004), // ffdf8ad4 IOHC3.PCIE0::IOHCDEV_PCIE_BRIDGE_CTL[0]
        Entry::rmw(0x13e31404, 0x00000004, 0x00000004), // ffdf8ae2 IOHC3.PCIE0::IOHCDEV_PCIE_BRIDGE_CTL[1]
        Entry::rmw(0x13c31004, 0x00000001, 0x00000001), // ffdf8af0 IOHC1.PCIE0::IOHCDEV_PCIE_BRIDGE_CTL[0]
        Entry::rmw(0x13c31404, 0x00000001, 0x00000001), // ffdf8afe IOHC1.PCIE0::IOHCDEV_PCIE_BRIDGE_CTL[1]
        Entry::rmw(0x13d31004, 0x00000001, 0x00000001), // ffdf8b0c IOHC2.PCIE0::IOHCDEV_PCIE_BRIDGE_CTL[0]
        Entry::rmw(0x13d31404, 0x00000001, 0x00000001), // ffdf8b1a IOHC2.PCIE0::IOHCDEV_PCIE_BRIDGE_CTL[1]
        Entry::rmw(0x13e31004, 0x00000001, 0x00000001), // ffdf8b28 IOHC3.PCIE0::IOHCDEV_PCIE_BRIDGE_CTL[0]
        Entry::rmw(0x13e31404, 0x00000001, 0x00000001), // ffdf8b36 IOHC3.PCIE0::IOHCDEV_PCIE_BRIDGE_CTL[1]
        Entry::rmw(0x04400000, 0xffc00000, 0x00000000).when(Knob::IohcClockGating, Cmp::Eq, 0x1), // ffdf8b44 SDPMUX0::SDPMUX_GCG_LCLK_CTL0 [PCD 0xfd IOHC/IOAGR/SDPMUX/IOAPIC clock gating, default 0x1]
        Entry::rmw(0x04400000, 0xffc00000, 0xffc00000).when(Knob::IohcClockGating, Cmp::Eq, 0x0), // ffdf8b5b SDPMUX0::SDPMUX_GCG_LCLK_CTL0 [PCD 0xfd IOHC/IOAGR/SDPMUX/IOAPIC clock gating, default 0x1]
        Entry::rmw(0x04400004, 0xffc00000, 0x00000000).when(Knob::IohcClockGating, Cmp::Eq, 0x1), // ffdf8b72 SDPMUX0::SDPMUX_GCG_LCLK_CTL1 [PCD 0xfd IOHC/IOAGR/SDPMUX/IOAPIC clock gating, default 0x1]
        Entry::rmw(0x04400004, 0xffc00000, 0xffc00000).when(Knob::IohcClockGating, Cmp::Eq, 0x0), // ffdf8b89 SDPMUX0::SDPMUX_GCG_LCLK_CTL1 [PCD 0xfd IOHC/IOAGR/SDPMUX/IOAPIC clock gating, default 0x1]
        Entry::rmw(0x04e00000, 0xffc00000, 0x00000000).when(Knob::IohcClockGating, Cmp::Eq, 0x1), // ffdf8ba0 SDPMUX1::SDPMUX_GCG_LCLK_CTL0 [PCD 0xfd IOHC/IOAGR/SDPMUX/IOAPIC clock gating, default 0x1]
        Entry::rmw(0x04e00004, 0xffc00000, 0x00000000).when(Knob::IohcClockGating, Cmp::Eq, 0x1), // ffdf8bb7 SDPMUX1::SDPMUX_GCG_LCLK_CTL1 [PCD 0xfd IOHC/IOAGR/SDPMUX/IOAPIC clock gating, default 0x1]
        Entry::rmw(0x04e00004, 0xffc00000, 0xffc00000).when(Knob::IohcClockGating, Cmp::Eq, 0x0), // ffdf8bce SDPMUX1::SDPMUX_GCG_LCLK_CTL1 [PCD 0xfd IOHC/IOAGR/SDPMUX/IOAPIC clock gating, default 0x1]
        Entry::rmw(0x04f00000, 0xffc00000, 0x00000000).when(Knob::IohcClockGating, Cmp::Eq, 0x1), // ffdf8be5 SDPMUX2::SDPMUX_GCG_LCLK_CTL0 [PCD 0xfd IOHC/IOAGR/SDPMUX/IOAPIC clock gating, default 0x1]
        Entry::rmw(0x04f00000, 0xffc00000, 0xffc00000).when(Knob::IohcClockGating, Cmp::Eq, 0x0), // ffdf8bfc SDPMUX2::SDPMUX_GCG_LCLK_CTL0 [PCD 0xfd IOHC/IOAGR/SDPMUX/IOAPIC clock gating, default 0x1]
        Entry::rmw(0x04f00004, 0xffc00000, 0x00000000).when(Knob::IohcClockGating, Cmp::Eq, 0x1), // ffdf8c13 SDPMUX2::SDPMUX_GCG_LCLK_CTL1 [PCD 0xfd IOHC/IOAGR/SDPMUX/IOAPIC clock gating, default 0x1]
        Entry::rmw(0x04f00004, 0xffc00000, 0xffc00000).when(Knob::IohcClockGating, Cmp::Eq, 0x0), // ffdf8c2a SDPMUX2::SDPMUX_GCG_LCLK_CTL1 [PCD 0xfd IOHC/IOAGR/SDPMUX/IOAPIC clock gating, default 0x1]
        Entry::rmw(0x05000000, 0xffc00000, 0x00000000).when(Knob::IohcClockGating, Cmp::Eq, 0x1), // ffdf8c41 SDPMUX3::SDPMUX_GCG_LCLK_CTL0 [PCD 0xfd IOHC/IOAGR/SDPMUX/IOAPIC clock gating, default 0x1]
        Entry::rmw(0x05000000, 0xffc00000, 0xffc00000).when(Knob::IohcClockGating, Cmp::Eq, 0x0), // ffdf8c58 SDPMUX3::SDPMUX_GCG_LCLK_CTL0 [PCD 0xfd IOHC/IOAGR/SDPMUX/IOAPIC clock gating, default 0x1]
        Entry::rmw(0x05000004, 0xffc00000, 0x00000000).when(Knob::IohcClockGating, Cmp::Eq, 0x1), // ffdf8c6f SDPMUX3::SDPMUX_GCG_LCLK_CTL1 [PCD 0xfd IOHC/IOAGR/SDPMUX/IOAPIC clock gating, default 0x1]
        Entry::rmw(0x05000004, 0xffc00000, 0xffc00000).when(Knob::IohcClockGating, Cmp::Eq, 0x0), // ffdf8c86 SDPMUX3::SDPMUX_GCG_LCLK_CTL1 [PCD 0xfd IOHC/IOAGR/SDPMUX/IOAPIC clock gating, default 0x1]
        Entry::rmw(0x17400004, 0x00010001, 0x00010001).when(Knob::SstClockGating, Cmp::Eq, 0x1), // ffdf8c9d SST(NBIO3.SST1)::SST_CLOCK_CTL[0] [PCD 0x102 SST clock gating, default 0x1]
        Entry::rmw(0x17400004, 0x00010001, 0x00000000).when(Knob::SstClockGating, Cmp::Eq, 0x0), // ffdf8cb4 SST(NBIO3.SST1)::SST_CLOCK_CTL[0] [PCD 0x102 SST clock gating, default 0x1]
        Entry::rmw(0x17400004, 0x0000ff00, 0x0000f000).when(Knob::SstClockGating, Cmp::Eq, 0x1), // ffdf8ccb SST(NBIO3.SST1)::SST_CLOCK_CTL[0] [PCD 0x102 SST clock gating, default 0x1]
        Entry::rmw(0x17400404, 0x00000010, 0x00000010).when(Knob::SstClockGating, Cmp::Eq, 0x1), // ffdf8ce2 SST(NBIO3.SST1)::SST_SION_WRAP_CFG_GCG_LCLK_CTL[0] [PCD 0x102 SST clock gating, default 0x1]
        Entry::rmw(0x17400404, 0x00000010, 0x00000000).when(Knob::SstClockGating, Cmp::Eq, 0x0), // ffdf8cf9 SST(NBIO3.SST1)::SST_SION_WRAP_CFG_GCG_LCLK_CTL[0] [PCD 0x102 SST clock gating, default 0x1]
        Entry::rmw(0x1013a21c, 0x00000001, 0x00000001).when(Knob::NbifClockGating, Cmp::Eq, 0x1), // ffdf8d10 NBIO0.NBIF0::NBIF_MGCG_CTL_LCLK [PCD 0x103 NBIF clock gating (0x3a21c bit0), default 0x1]
        Entry::rmw(0x1053a21c, 0x00000001, 0x00000001).when(Knob::NbifClockGating, Cmp::Eq, 0x1), // ffdf8d27 NBIO0.NBIF1::NBIF_MGCG_CTL_LCLK [PCD 0x103 NBIF clock gating (0x3a21c bit0), default 0x1]
        Entry::rmw(0x1093a21c, 0x00000001, 0x00000001).when(Knob::NbifClockGating, Cmp::Eq, 0x1), // ffdf8d3e NBIO0.NBIF2::NBIF_MGCG_CTL_LCLK [PCD 0x103 NBIF clock gating (0x3a21c bit0), default 0x1]
        Entry::rmw(0x1023a21c, 0x00000001, 0x00000001).when(Knob::NbifClockGating, Cmp::Eq, 0x1), // ffdf8d55 NBIO1.NBIF0::NBIF_MGCG_CTL_LCLK [PCD 0x103 NBIF clock gating (0x3a21c bit0), default 0x1]
        Entry::rmw(0x1063a21c, 0x00000001, 0x00000001).when(Knob::NbifClockGating, Cmp::Eq, 0x1), // ffdf8d6c NBIO1.NBIF1::NBIF_MGCG_CTL_LCLK [PCD 0x103 NBIF clock gating (0x3a21c bit0), default 0x1]
        Entry::rmw(0x10a3a21c, 0x00000001, 0x00000001).when(Knob::NbifClockGating, Cmp::Eq, 0x1), // ffdf8d83 NBIO1.NBIF2::NBIF_MGCG_CTL_LCLK [PCD 0x103 NBIF clock gating (0x3a21c bit0), default 0x1]
        Entry::rmw(0x1033a21c, 0x00000001, 0x00000001).when(Knob::NbifClockGating, Cmp::Eq, 0x1), // ffdf8d9a NBIO2.NBIF0::NBIF_MGCG_CTL_LCLK [PCD 0x103 NBIF clock gating (0x3a21c bit0), default 0x1]
        Entry::rmw(0x1073a21c, 0x00000001, 0x00000001).when(Knob::NbifClockGating, Cmp::Eq, 0x1), // ffdf8db1 NBIO2.NBIF1::NBIF_MGCG_CTL_LCLK [PCD 0x103 NBIF clock gating (0x3a21c bit0), default 0x1]
        Entry::rmw(0x10b3a21c, 0x00000001, 0x00000001).when(Knob::NbifClockGating, Cmp::Eq, 0x1), // ffdf8dc8 NBIO2.NBIF2::NBIF_MGCG_CTL_LCLK [PCD 0x103 NBIF clock gating (0x3a21c bit0), default 0x1]
        Entry::rmw(0x1043a21c, 0x00000001, 0x00000001).when(Knob::NbifClockGating, Cmp::Eq, 0x1), // ffdf8ddf NBIO3.NBIF0::NBIF_MGCG_CTL_LCLK [PCD 0x103 NBIF clock gating (0x3a21c bit0), default 0x1]
        Entry::rmw(0x1083a21c, 0x00000001, 0x00000001).when(Knob::NbifClockGating, Cmp::Eq, 0x1), // ffdf8df6 NBIO3.NBIF1::NBIF_MGCG_CTL_LCLK [PCD 0x103 NBIF clock gating (0x3a21c bit0), default 0x1]
        Entry::rmw(0x10c3a21c, 0x00000001, 0x00000001).when(Knob::NbifClockGating, Cmp::Eq, 0x1), // ffdf8e0d NBIO3.NBIF2::NBIF_MGCG_CTL_LCLK [PCD 0x103 NBIF clock gating (0x3a21c bit0), default 0x1]
        Entry::rmw(0x01811008, 0x00010000, 0x00010000), // ffdf8e24 NBIO0.NBIF1.ALT::NBIF_ALT_BGEN_BYP_SHUB
        Entry::rmw(0x01911008, 0x00010000, 0x00010000), // ffdf8e32 NBIO1.NBIF1.ALT::NBIF_ALT_BGEN_BYP_SHUB
    ];

    /// `ssp.nbio`: 301 records. Every NBIO quadrant.
    ///
    /// rome-s8030-v404 AmdNbioBaseSspPei a67a75d2-ccce-49c1-1bcd-61c310527e89, PE sha256 3fbb3004059d7868…,
    /// table VA 0xffdf8e48, observed bytes.
    pub static NBIO: &[Entry] = &[
        Entry::rmw(0x13b10118, 0x00000001, 0x00000002), // ffdf8e48 IOHC0::IOHC_FCTL
        Entry::rmw(0x13b10230, 0x00000003, 0x00000001), // ffdf8e56
        Entry::rmw(0x13b10028, 0x0fffffff, 0x02620006), // ffdf8e64 IOHC0::IOHC_PCIE_CRS_COUNT
        Entry::write(0x13b14400, 0x08080808), // ffdf8e72 IOHC0::IOHC_SION_S0_CLIREQ_BURST_LOW[0]
        Entry::write(0x13b14804, 0x08080808), // ffdf8e7c IOHC0::IOHC_SION_S0_CLIREQ_BURST_LOW[1]
        Entry::write(0x13b14c08, 0x08080808), // ffdf8e86 IOHC0::IOHC_SION_S0_CLIREQ_BURST_LOW[2]
        Entry::write(0x13b1500c, 0x08080808), // ffdf8e90 IOHC0::IOHC_SION_S0_CLIREQ_BURST_LOW[3]
        Entry::write(0x13b15410, 0x08080808), // ffdf8e9a IOHC0::IOHC_SION_S0_CLIREQ_BURST_LOW[4]
        Entry::write(0x13b15814, 0x08080808), // ffdf8ea4 IOHC0::IOHC_SION_S0_CLIREQ_BURST_LOW[5]
        Entry::write(0x13b15c18, 0x08080808), // ffdf8eae IOHC0::IOHC_SION_S0_CLIREQ_BURST_LOW[6]
        Entry::write(0x13b14404, 0x08080808), // ffdf8eb8 IOHC0::IOHC_SION_S0_CLIREQ_BURST_HI[0]
        Entry::write(0x13b14808, 0x08080808), // ffdf8ec2 IOHC0::IOHC_SION_S0_CLIREQ_BURST_HI[1]
        Entry::write(0x13b14c0c, 0x08080808), // ffdf8ecc IOHC0::IOHC_SION_S0_CLIREQ_BURST_HI[2]
        Entry::write(0x13b15010, 0x08080808), // ffdf8ed6 IOHC0::IOHC_SION_S0_CLIREQ_BURST_HI[3]
        Entry::write(0x13b15414, 0x08080808), // ffdf8ee0 IOHC0::IOHC_SION_S0_CLIREQ_BURST_HI[4]
        Entry::write(0x13b15818, 0x08080808), // ffdf8eea IOHC0::IOHC_SION_S0_CLIREQ_BURST_HI[5]
        Entry::write(0x13b15c1c, 0x08080808), // ffdf8ef4 IOHC0::IOHC_SION_S0_CLIREQ_BURST_HI[6]
        Entry::write(0x13b14408, 0x21212121), // ffdf8efe IOHC0::IOHC_SION_S0_CLIREQ_TIME_LOW[0]
        Entry::write(0x13b1480c, 0x21212121), // ffdf8f08 IOHC0::IOHC_SION_S0_CLIREQ_TIME_LOW[1]
        Entry::write(0x13b14c10, 0x21212121), // ffdf8f12 IOHC0::IOHC_SION_S0_CLIREQ_TIME_LOW[2]
        Entry::write(0x13b1440c, 0x21212121), // ffdf8f1c IOHC0::IOHC_SION_S0_CLIREQ_TIME_HI[0]
        Entry::write(0x13b14810, 0x21212121), // ffdf8f26 IOHC0::IOHC_SION_S0_CLIREQ_TIME_HI[1]
        Entry::write(0x13b14c14, 0x21212121), // ffdf8f30 IOHC0::IOHC_SION_S0_CLIREQ_TIME_HI[2]
        Entry::write(0x13b15014, 0x84218421), // ffdf8f3a IOHC0::IOHC_SION_S0_CLIREQ_TIME_LOW[3]
        Entry::write(0x13b15418, 0x84218421), // ffdf8f44 IOHC0::IOHC_SION_S0_CLIREQ_TIME_LOW[4]
        Entry::write(0x13b15018, 0x84218421), // ffdf8f4e IOHC0::IOHC_SION_S0_CLIREQ_TIME_HI[3]
        Entry::write(0x13b1541c, 0x84218421), // ffdf8f58 IOHC0::IOHC_SION_S0_CLIREQ_TIME_HI[4]
        Entry::write(0x13b1581c, 0x85218521), // ffdf8f62 IOHC0::IOHC_SION_S0_CLIREQ_TIME_LOW[5]
        Entry::write(0x13b15820, 0x85218521), // ffdf8f6c IOHC0::IOHC_SION_S0_CLIREQ_TIME_HI[5]
        Entry::write(0x13b14430, 0x08080808), // ffdf8f76 IOHC0::IOHC_SION_S1_CLIREQ_BURST_LOW[0]
        Entry::write(0x13b14834, 0x08080808), // ffdf8f80 IOHC0::IOHC_SION_S1_CLIREQ_BURST_LOW[1]
        Entry::write(0x13b14c38, 0x08080808), // ffdf8f8a IOHC0::IOHC_SION_S1_CLIREQ_BURST_LOW[2]
        Entry::write(0x13b1503c, 0x08080808), // ffdf8f94 IOHC0::IOHC_SION_S1_CLIREQ_BURST_LOW[3]
        Entry::write(0x13b15440, 0x08080808), // ffdf8f9e IOHC0::IOHC_SION_S1_CLIREQ_BURST_LOW[4]
        Entry::write(0x13b15844, 0x08080808), // ffdf8fa8 IOHC0::IOHC_SION_S1_CLIREQ_BURST_LOW[5]
        Entry::write(0x13b15c48, 0x08080808), // ffdf8fb2 IOHC0::IOHC_SION_S1_CLIREQ_BURST_LOW[6]
        Entry::write(0x13b14434, 0x08080808), // ffdf8fbc IOHC0::IOHC_SION_S1_CLIREQ_BURST_HI[0]
        Entry::write(0x13b14838, 0x08080808), // ffdf8fc6 IOHC0::IOHC_SION_S1_CLIREQ_BURST_HI[1]
        Entry::write(0x13b14c3c, 0x08080808), // ffdf8fd0 IOHC0::IOHC_SION_S1_CLIREQ_BURST_HI[2]
        Entry::write(0x13b15040, 0x08080808), // ffdf8fda IOHC0::IOHC_SION_S1_CLIREQ_BURST_HI[3]
        Entry::write(0x13b15444, 0x08080808), // ffdf8fe4 IOHC0::IOHC_SION_S1_CLIREQ_BURST_HI[4]
        Entry::write(0x13b15848, 0x08080808), // ffdf8fee IOHC0::IOHC_SION_S1_CLIREQ_BURST_HI[5]
        Entry::write(0x13b15c4c, 0x08080808), // ffdf8ff8 IOHC0::IOHC_SION_S1_CLIREQ_BURST_HI[6]
        Entry::write(0x13b14410, 0x02020202), // ffdf9002 IOHC0::IOHC_SION_S0_RDRSP_BURST_LOW[0]
        Entry::write(0x13b14814, 0x02020202), // ffdf900c IOHC0::IOHC_SION_S0_RDRSP_BURST_LOW[1]
        Entry::write(0x13b14c18, 0x02020202), // ffdf9016 IOHC0::IOHC_SION_S0_RDRSP_BURST_LOW[2]
        Entry::write(0x13b1501c, 0x02020202), // ffdf9020 IOHC0::IOHC_SION_S0_RDRSP_BURST_LOW[3]
        Entry::write(0x13b15420, 0x02020202), // ffdf902a IOHC0::IOHC_SION_S0_RDRSP_BURST_LOW[4]
        Entry::write(0x13b15824, 0x02020202), // ffdf9034 IOHC0::IOHC_SION_S0_RDRSP_BURST_LOW[5]
        Entry::write(0x13b15c28, 0x02020202), // ffdf903e IOHC0::IOHC_SION_S0_RDRSP_BURST_LOW[6]
        Entry::write(0x13b14414, 0x02020202), // ffdf9048 IOHC0::IOHC_SION_S0_RDRSP_BURST_HI[0]
        Entry::write(0x13b14818, 0x02020202), // ffdf9052 IOHC0::IOHC_SION_S0_RDRSP_BURST_HI[1]
        Entry::write(0x13b14c1c, 0x02020202), // ffdf905c IOHC0::IOHC_SION_S0_RDRSP_BURST_HI[2]
        Entry::write(0x13b15020, 0x02020202), // ffdf9066 IOHC0::IOHC_SION_S0_RDRSP_BURST_HI[3]
        Entry::write(0x13b15424, 0x02020202), // ffdf9070 IOHC0::IOHC_SION_S0_RDRSP_BURST_HI[4]
        Entry::write(0x13b15828, 0x02020202), // ffdf907a IOHC0::IOHC_SION_S0_RDRSP_BURST_HI[5]
        Entry::write(0x13b15c2c, 0x02020202), // ffdf9084 IOHC0::IOHC_SION_S0_RDRSP_BURST_HI[6]
        Entry::write(0x13b14440, 0x02020202), // ffdf908e IOHC0::IOHC_SION_S1_RDRSP_BURST_LOW[0]
        Entry::write(0x13b14844, 0x02020202), // ffdf9098 IOHC0::IOHC_SION_S1_RDRSP_BURST_LOW[1]
        Entry::write(0x13b14c48, 0x02020202), // ffdf90a2 IOHC0::IOHC_SION_S1_RDRSP_BURST_LOW[2]
        Entry::write(0x13b1504c, 0x02020202), // ffdf90ac IOHC0::IOHC_SION_S1_RDRSP_BURST_LOW[3]
        Entry::write(0x13b15450, 0x02020202), // ffdf90b6 IOHC0::IOHC_SION_S1_RDRSP_BURST_LOW[4]
        Entry::write(0x13b15854, 0x02020202), // ffdf90c0 IOHC0::IOHC_SION_S1_RDRSP_BURST_LOW[5]
        Entry::write(0x13b15c58, 0x02020202), // ffdf90ca IOHC0::IOHC_SION_S1_RDRSP_BURST_LOW[6]
        Entry::write(0x13b14444, 0x02020202), // ffdf90d4 IOHC0::IOHC_SION_S1_RDRSP_BURST_HI[0]
        Entry::write(0x13b14848, 0x02020202), // ffdf90de IOHC0::IOHC_SION_S1_RDRSP_BURST_HI[1]
        Entry::write(0x13b14c4c, 0x02020202), // ffdf90e8 IOHC0::IOHC_SION_S1_RDRSP_BURST_HI[2]
        Entry::write(0x13b15050, 0x02020202), // ffdf90f2 IOHC0::IOHC_SION_S1_RDRSP_BURST_HI[3]
        Entry::write(0x13b15454, 0x02020202), // ffdf90fc IOHC0::IOHC_SION_S1_RDRSP_BURST_HI[4]
        Entry::write(0x13b15858, 0x02020202), // ffdf9106 IOHC0::IOHC_SION_S1_RDRSP_BURST_HI[5]
        Entry::write(0x13b15c5c, 0x02020202), // ffdf9110 IOHC0::IOHC_SION_S1_RDRSP_BURST_HI[6]
        Entry::write(0x15b00400, 0x08080808), // ffdf911a IOAGR0::IOAGR_SION_S0_CLIREQ_BURST_LOW[0]
        Entry::write(0x15b00800, 0x08080808), // ffdf9124 IOAGR0::IOAGR_SION_S0_CLIREQ_BURST_LOW[1]
        Entry::write(0x15b00c00, 0x08080808), // ffdf912e IOAGR0::IOAGR_SION_S0_CLIREQ_BURST_LOW[2]
        Entry::write(0x15b01000, 0x08080808), // ffdf9138 IOAGR0::IOAGR_SION_S0_CLIREQ_BURST_LOW[3]
        Entry::write(0x15b00404, 0x08080808), // ffdf9142 IOAGR0::IOAGR_SION_S0_CLIREQ_BURST_HI[0]
        Entry::write(0x15b00804, 0x08080808), // ffdf914c IOAGR0::IOAGR_SION_S0_CLIREQ_BURST_HI[1]
        Entry::write(0x15b00c04, 0x08080808), // ffdf9156 IOAGR0::IOAGR_SION_S0_CLIREQ_BURST_HI[2]
        Entry::write(0x15b01004, 0x08080808), // ffdf9160 IOAGR0::IOAGR_SION_S0_CLIREQ_BURST_HI[3]
        Entry::write(0x15b00408, 0x21212121), // ffdf916a IOAGR0::IOAGR_SION_S0_CLIREQ_TIME_LOW[0]
        Entry::write(0x15b00808, 0x21212121), // ffdf9174 IOAGR0::IOAGR_SION_S0_CLIREQ_TIME_LOW[1]
        Entry::write(0x15b00c08, 0x21212121), // ffdf917e IOAGR0::IOAGR_SION_S0_CLIREQ_TIME_LOW[2]
        Entry::write(0x15b0040c, 0x21212121), // ffdf9188 IOAGR0::IOAGR_SION_S0_CLIREQ_TIME_HI[0]
        Entry::write(0x15b0080c, 0x21212121), // ffdf9192 IOAGR0::IOAGR_SION_S0_CLIREQ_TIME_HI[1]
        Entry::write(0x15b00c0c, 0x21212121), // ffdf919c IOAGR0::IOAGR_SION_S0_CLIREQ_TIME_HI[2]
        Entry::write(0x15b01008, 0x84218421), // ffdf91a6 IOAGR0::IOAGR_SION_S0_CLIREQ_TIME_LOW[3]
        Entry::write(0x15b0100c, 0x84218421), // ffdf91b0 IOAGR0::IOAGR_SION_S0_CLIREQ_TIME_HI[3]
        Entry::write(0x15b00430, 0x08080808), // ffdf91ba IOAGR0::IOAGR_SION_S1_CLIREQ_BURST_LOW[0]
        Entry::write(0x15b00830, 0x08080808), // ffdf91c4 IOAGR0::IOAGR_SION_S1_CLIREQ_BURST_LOW[1]
        Entry::write(0x15b00c30, 0x08080808), // ffdf91ce IOAGR0::IOAGR_SION_S1_CLIREQ_BURST_LOW[2]
        Entry::write(0x15b01030, 0x08080808), // ffdf91d8 IOAGR0::IOAGR_SION_S1_CLIREQ_BURST_LOW[3]
        Entry::write(0x15b00434, 0x08080808), // ffdf91e2 IOAGR0::IOAGR_SION_S1_CLIREQ_BURST_HI[0]
        Entry::write(0x15b00834, 0x08080808), // ffdf91ec IOAGR0::IOAGR_SION_S1_CLIREQ_BURST_HI[1]
        Entry::write(0x15b00c34, 0x08080808), // ffdf91f6 IOAGR0::IOAGR_SION_S1_CLIREQ_BURST_HI[2]
        Entry::write(0x15b01034, 0x08080808), // ffdf9200 IOAGR0::IOAGR_SION_S1_CLIREQ_BURST_HI[3]
        Entry::write(0x15b00410, 0x02020202), // ffdf920a IOAGR0::IOAGR_SION_S0_RDRSP_BURST_LOW[0]
        Entry::write(0x15b00810, 0x02020202), // ffdf9214 IOAGR0::IOAGR_SION_S0_RDRSP_BURST_LOW[1]
        Entry::write(0x15b00c10, 0x02020202), // ffdf921e IOAGR0::IOAGR_SION_S0_RDRSP_BURST_LOW[2]
        Entry::write(0x15b01010, 0x02020202), // ffdf9228 IOAGR0::IOAGR_SION_S0_RDRSP_BURST_LOW[3]
        Entry::write(0x15b00414, 0x02020202), // ffdf9232 IOAGR0::IOAGR_SION_S0_RDRSP_BURST_HI[0]
        Entry::write(0x15b00814, 0x02020202), // ffdf923c IOAGR0::IOAGR_SION_S0_RDRSP_BURST_HI[1]
        Entry::write(0x15b00c14, 0x02020202), // ffdf9246 IOAGR0::IOAGR_SION_S0_RDRSP_BURST_HI[2]
        Entry::write(0x15b01014, 0x02020202), // ffdf9250 IOAGR0::IOAGR_SION_S0_RDRSP_BURST_HI[3]
        Entry::write(0x15b00440, 0x02020202), // ffdf925a IOAGR0::IOAGR_SION_S1_RDRSP_BURST_LOW[0]
        Entry::write(0x15b00840, 0x02020202), // ffdf9264 IOAGR0::IOAGR_SION_S1_RDRSP_BURST_LOW[1]
        Entry::write(0x15b00c40, 0x02020202), // ffdf926e IOAGR0::IOAGR_SION_S1_RDRSP_BURST_LOW[2]
        Entry::write(0x15b01040, 0x02020202), // ffdf9278 IOAGR0::IOAGR_SION_S1_RDRSP_BURST_LOW[3]
        Entry::write(0x15b00444, 0x02020202), // ffdf9282 IOAGR0::IOAGR_SION_S1_RDRSP_BURST_HI[0]
        Entry::write(0x15b00844, 0x02020202), // ffdf928c IOAGR0::IOAGR_SION_S1_RDRSP_BURST_HI[1]
        Entry::write(0x15b00c44, 0x02020202), // ffdf9296 IOAGR0::IOAGR_SION_S1_RDRSP_BURST_HI[2]
        Entry::write(0x15b01044, 0x02020202), // ffdf92a0 IOAGR0::IOAGR_SION_S1_RDRSP_BURST_HI[3]
        Entry::write(0x04400400, 0x08080808), // ffdf92aa SDPMUX0::SDPMUX_SION_S0_CLIREQ_BURST_LOW[0]
        Entry::write(0x04400800, 0x08080808), // ffdf92b4 SDPMUX0::SDPMUX_SION_S0_CLIREQ_BURST_LOW[1]
        Entry::write(0x04400c00, 0x08080808), // ffdf92be SDPMUX0::SDPMUX_SION_S0_CLIREQ_BURST_LOW[2]
        Entry::write(0x04401000, 0x08080808), // ffdf92c8 SDPMUX0::SDPMUX_SION_S0_CLIREQ_BURST_LOW[3]
        Entry::write(0x04401400, 0x08080808), // ffdf92d2 SDPMUX0::SDPMUX_SION_S0_CLIREQ_BURST_LOW[4]
        Entry::write(0x04400404, 0x08080808), // ffdf92dc SDPMUX0::SDPMUX_SION_S0_CLIREQ_BURST_HI[0]
        Entry::write(0x04400804, 0x08080808), // ffdf92e6 SDPMUX0::SDPMUX_SION_S0_CLIREQ_BURST_HI[1]
        Entry::write(0x04400c04, 0x08080808), // ffdf92f0 SDPMUX0::SDPMUX_SION_S0_CLIREQ_BURST_HI[2]
        Entry::write(0x04401004, 0x08080808), // ffdf92fa SDPMUX0::SDPMUX_SION_S0_CLIREQ_BURST_HI[3]
        Entry::write(0x04401404, 0x08080808), // ffdf9304 SDPMUX0::SDPMUX_SION_S0_CLIREQ_BURST_HI[4]
        Entry::write(0x04400408, 0x21212121), // ffdf930e SDPMUX0::SDPMUX_SION_S0_CLIREQ_TIME_LOW[0]
        Entry::write(0x04400808, 0x21212121), // ffdf9318 SDPMUX0::SDPMUX_SION_S0_CLIREQ_TIME_LOW[1]
        Entry::write(0x04400c08, 0x21212121), // ffdf9322 SDPMUX0::SDPMUX_SION_S0_CLIREQ_TIME_LOW[2]
        Entry::write(0x04401008, 0x21212121), // ffdf932c SDPMUX0::SDPMUX_SION_S0_CLIREQ_TIME_LOW[3]
        Entry::write(0x04401408, 0x21212121), // ffdf9336 SDPMUX0::SDPMUX_SION_S0_CLIREQ_TIME_LOW[4]
        Entry::write(0x0440040c, 0x21212121), // ffdf9340 SDPMUX0::SDPMUX_SION_S0_CLIREQ_TIME_HI[0]
        Entry::write(0x0440080c, 0x21212121), // ffdf934a SDPMUX0::SDPMUX_SION_S0_CLIREQ_TIME_HI[1]
        Entry::write(0x04400c0c, 0x21212121), // ffdf9354 SDPMUX0::SDPMUX_SION_S0_CLIREQ_TIME_HI[2]
        Entry::write(0x0440100c, 0x21212121), // ffdf935e SDPMUX0::SDPMUX_SION_S0_CLIREQ_TIME_HI[3]
        Entry::write(0x0440140c, 0x21212121), // ffdf9368 SDPMUX0::SDPMUX_SION_S0_CLIREQ_TIME_HI[4]
        Entry::write(0x04400430, 0x08080808), // ffdf9372 SDPMUX0::SDPMUX_SION_S1_CLIREQ_BURST_LOW[0]
        Entry::write(0x04400830, 0x08080808), // ffdf937c SDPMUX0::SDPMUX_SION_S1_CLIREQ_BURST_LOW[1]
        Entry::write(0x04400c30, 0x08080808), // ffdf9386 SDPMUX0::SDPMUX_SION_S1_CLIREQ_BURST_LOW[2]
        Entry::write(0x04401030, 0x08080808), // ffdf9390 SDPMUX0::SDPMUX_SION_S1_CLIREQ_BURST_LOW[3]
        Entry::write(0x04401430, 0x08080808), // ffdf939a SDPMUX0::SDPMUX_SION_S1_CLIREQ_BURST_LOW[4]
        Entry::write(0x04400434, 0x08080808), // ffdf93a4 SDPMUX0::SDPMUX_SION_S1_CLIREQ_BURST_HI[0]
        Entry::write(0x04400834, 0x08080808), // ffdf93ae SDPMUX0::SDPMUX_SION_S1_CLIREQ_BURST_HI[1]
        Entry::write(0x04400c34, 0x08080808), // ffdf93b8 SDPMUX0::SDPMUX_SION_S1_CLIREQ_BURST_HI[2]
        Entry::write(0x04401034, 0x08080808), // ffdf93c2 SDPMUX0::SDPMUX_SION_S1_CLIREQ_BURST_HI[3]
        Entry::write(0x04401434, 0x08080808), // ffdf93cc SDPMUX0::SDPMUX_SION_S1_CLIREQ_BURST_HI[4]
        Entry::write(0x04400410, 0x02020202), // ffdf93d6 SDPMUX0::SDPMUX_SION_S0_RDRSP_BURST_LOW[0]
        Entry::write(0x04400810, 0x02020202), // ffdf93e0 SDPMUX0::SDPMUX_SION_S0_RDRSP_BURST_LOW[1]
        Entry::write(0x04400c10, 0x02020202), // ffdf93ea SDPMUX0::SDPMUX_SION_S0_RDRSP_BURST_LOW[2]
        Entry::write(0x04401010, 0x02020202), // ffdf93f4 SDPMUX0::SDPMUX_SION_S0_RDRSP_BURST_LOW[3]
        Entry::write(0x04401410, 0x02020202), // ffdf93fe SDPMUX0::SDPMUX_SION_S0_RDRSP_BURST_LOW[4]
        Entry::write(0x04400414, 0x02020202), // ffdf9408 SDPMUX0::SDPMUX_SION_S0_RDRSP_BURST_HI[0]
        Entry::write(0x04400814, 0x02020202), // ffdf9412 SDPMUX0::SDPMUX_SION_S0_RDRSP_BURST_HI[1]
        Entry::write(0x04400c14, 0x02020202), // ffdf941c SDPMUX0::SDPMUX_SION_S0_RDRSP_BURST_HI[2]
        Entry::write(0x04401014, 0x02020202), // ffdf9426 SDPMUX0::SDPMUX_SION_S0_RDRSP_BURST_HI[3]
        Entry::write(0x04401414, 0x02020202), // ffdf9430 SDPMUX0::SDPMUX_SION_S0_RDRSP_BURST_HI[4]
        Entry::write(0x04400440, 0x02020202), // ffdf943a SDPMUX0::SDPMUX_SION_S1_RDRSP_BURST_LOW[0]
        Entry::write(0x04400840, 0x02020202), // ffdf9444 SDPMUX0::SDPMUX_SION_S1_RDRSP_BURST_LOW[1]
        Entry::write(0x04400c40, 0x02020202), // ffdf944e SDPMUX0::SDPMUX_SION_S1_RDRSP_BURST_LOW[2]
        Entry::write(0x04401040, 0x02020202), // ffdf9458 SDPMUX0::SDPMUX_SION_S1_RDRSP_BURST_LOW[3]
        Entry::write(0x04401440, 0x02020202), // ffdf9462 SDPMUX0::SDPMUX_SION_S1_RDRSP_BURST_LOW[4]
        Entry::write(0x04400444, 0x02020202), // ffdf946c SDPMUX0::SDPMUX_SION_S1_RDRSP_BURST_HI[0]
        Entry::write(0x04400844, 0x02020202), // ffdf9476 SDPMUX0::SDPMUX_SION_S1_RDRSP_BURST_HI[1]
        Entry::write(0x04400c44, 0x02020202), // ffdf9480 SDPMUX0::SDPMUX_SION_S1_RDRSP_BURST_HI[2]
        Entry::write(0x04401044, 0x02020202), // ffdf948a SDPMUX0::SDPMUX_SION_S1_RDRSP_BURST_HI[3]
        Entry::write(0x04401444, 0x02020202), // ffdf9494 SDPMUX0::SDPMUX_SION_S1_RDRSP_BURST_HI[4]
        Entry::write(0x13b14884, 0x00000040), // ffdf949e IOHC0::IOHC_SION_Sn_CLI_NP_DEFICIT[1]
        Entry::write(0x13b14c88, 0x00000040), // ffdf94a8 IOHC0::IOHC_SION_Sn_CLI_NP_DEFICIT[2]
        Entry::write(0x13b1508c, 0x00000040), // ffdf94b2 IOHC0::IOHC_SION_Sn_CLI_NP_DEFICIT[3]
        Entry::write(0x13b15490, 0x00000040), // ffdf94bc IOHC0::IOHC_SION_Sn_CLI_NP_DEFICIT[4]
        Entry::write(0x13b14480, 0x00000040), // ffdf94c6 IOHC0::IOHC_SION_Sn_CLI_NP_DEFICIT[0]
        Entry::rmw(0x13b14044, 0x1f7f1f7f, 0x1030102f), // ffdf94d0 IOHC0::IOHC_USB_QOS_CTL
        Entry::rmw(0x14300040, 0x001f0037, 0x00100000), // ffdf94de IOAPIC0::IOAPIC_ROUTE[0]
        Entry::rmw(0x14300044, 0x001f0037, 0x00110001), // ffdf94ec IOAPIC0::IOAPIC_ROUTE[1]
        Entry::rmw(0x14300048, 0x001f0037, 0x00120002), // ffdf94fa IOAPIC0::IOAPIC_ROUTE[2]
        Entry::rmw(0x1430004c, 0x001f0037, 0x00130003), // ffdf9508 IOAPIC0::IOAPIC_ROUTE[3]
        Entry::rmw(0x14300050, 0x001f0037, 0x00100004), // ffdf9516 IOAPIC0::IOAPIC_ROUTE[4]
        Entry::rmw(0x14300054, 0x001f0037, 0x00110005), // ffdf9524 IOAPIC0::IOAPIC_ROUTE[5]
        Entry::rmw(0x14300058, 0x001f0037, 0x00120006), // ffdf9532 IOAPIC0::IOAPIC_ROUTE[6]
        Entry::rmw(0x1430005c, 0x001f0037, 0x00130007), // ffdf9540 IOAPIC0::IOAPIC_ROUTE[7]
        Entry::rmw(0x14300060, 0x001f0037, 0x000c0027), // ffdf954e IOAPIC0::IOAPIC_ROUTE[8]
        Entry::rmw(0x14300064, 0x001f0037, 0x000d0026), // ffdf955c IOAPIC0::IOAPIC_ROUTE[9]
        Entry::rmw(0x14300068, 0x001f0037, 0x000e0025), // ffdf956a IOAPIC0::IOAPIC_ROUTE[10]
        Entry::rmw(0x1430006c, 0x001f0037, 0x000f0024), // ffdf9578 IOAPIC0::IOAPIC_ROUTE[11]
        Entry::rmw(0x14300070, 0x001f0037, 0x000c0023), // ffdf9586 IOAPIC0::IOAPIC_ROUTE[12]
        Entry::rmw(0x14300074, 0x001f0037, 0x000d0022), // ffdf9594 IOAPIC0::IOAPIC_ROUTE[13]
        Entry::rmw(0x14300078, 0x001f0037, 0x000e0021), // ffdf95a2 IOAPIC0::IOAPIC_ROUTE[14]
        Entry::rmw(0x1430007c, 0x001f0037, 0x000f0020), // ffdf95b0 IOAPIC0::IOAPIC_ROUTE[15]
        Entry::rmw(0x14300080, 0x001f0037, 0x00080030), // ffdf95be IOAPIC0::IOAPIC_ROUTE[16]
        Entry::rmw(0x14300084, 0x001f0037, 0x00090031), // ffdf95cc IOAPIC0::IOAPIC_ROUTE[17]
        Entry::rmw(0x14300088, 0x001f0037, 0x000a0032), // ffdf95da IOAPIC0::IOAPIC_ROUTE[18]
        Entry::rmw(0x1430008c, 0x001f0037, 0x000b0033), // ffdf95e8 IOAPIC0::IOAPIC_ROUTE[19]
        Entry::rmw(0x14300090, 0x001f0037, 0x00080034), // ffdf95f6 IOAPIC0::IOAPIC_ROUTE[20]
        Entry::rmw(0x14300094, 0x001f0037, 0x00090035), // ffdf9604 IOAPIC0::IOAPIC_ROUTE[21]
        Entry::rmw(0x13b10020, 0x00000003, 0x00000001), // ffdf9612 IOHC0::IOHC_REFCLK_MODE
        Entry::rmw(0x13b10348, 0x00000001, 0x00000001), // ffdf9620 IOHC0::IOHC_SDP_EARLY_WAKE_UP
        Entry::rmw(0x15b00090, 0x00000001, 0x00000001), // ffdf962e IOAGR0::IOAGR_EARLY_WAKE_UP
        Entry::rmw(0x13b10088, 0xffc00000, 0x00000000).when(Knob::IohcClockGating, Cmp::Eq, 0x1), // ffdf963c IOHC0::IOHC_GCG_LCLK_CTL0 [PCD 0xfd IOHC/IOAGR/SDPMUX/IOAPIC clock gating, default 0x1]
        Entry::rmw(0x13b10088, 0xffc00000, 0xffc00000).when(Knob::IohcClockGating, Cmp::Eq, 0x0), // ffdf9653 IOHC0::IOHC_GCG_LCLK_CTL0 [PCD 0xfd IOHC/IOAGR/SDPMUX/IOAPIC clock gating, default 0x1]
        Entry::rmw(0x13b1008c, 0xffc00000, 0x00000000).when(Knob::IohcClockGating, Cmp::Eq, 0x1), // ffdf966a IOHC0::IOHC_GCG_LCLK_CTL1 [PCD 0xfd IOHC/IOAGR/SDPMUX/IOAPIC clock gating, default 0x1]
        Entry::rmw(0x13b1008c, 0xffc00000, 0xffc00000).when(Knob::IohcClockGating, Cmp::Eq, 0x0), // ffdf9681 IOHC0::IOHC_GCG_LCLK_CTL1 [PCD 0xfd IOHC/IOAGR/SDPMUX/IOAPIC clock gating, default 0x1]
        Entry::rmw(0x13b10090, 0xffc00000, 0x00000000).when(Knob::IohcClockGating, Cmp::Eq, 0x1), // ffdf9698 IOHC0::IOHC_GCG_LCLK_CTL2 [PCD 0xfd IOHC/IOAGR/SDPMUX/IOAPIC clock gating, default 0x1]
        Entry::rmw(0x13b10090, 0xffc00000, 0xffc00000).when(Knob::IohcClockGating, Cmp::Eq, 0x0), // ffdf96af IOHC0::IOHC_GCG_LCLK_CTL2 [PCD 0xfd IOHC/IOAGR/SDPMUX/IOAPIC clock gating, default 0x1]
        Entry::rmw(0x15b00000, 0xffc00000, 0x00000000).when(Knob::IohcClockGating, Cmp::Eq, 0x1), // ffdf96c6 IOAGR0::IOAGR_GCG_LCLK_CTL0 [PCD 0xfd IOHC/IOAGR/SDPMUX/IOAPIC clock gating, default 0x1]
        Entry::rmw(0x15b00000, 0xffc00000, 0xffc00000).when(Knob::IohcClockGating, Cmp::Eq, 0x0), // ffdf96dd IOAGR0::IOAGR_GCG_LCLK_CTL0 [PCD 0xfd IOHC/IOAGR/SDPMUX/IOAPIC clock gating, default 0x1]
        Entry::rmw(0x15b00004, 0xf0000000, 0x00000000).when(Knob::IohcClockGating, Cmp::Eq, 0x1), // ffdf96f4 IOAGR0::IOAGR_GCG_LCLK_CTL1 [PCD 0xfd IOHC/IOAGR/SDPMUX/IOAPIC clock gating, default 0x1]
        Entry::rmw(0x15b00004, 0xf0000000, 0xf0000000).when(Knob::IohcClockGating, Cmp::Eq, 0x0), // ffdf970b IOAGR0::IOAGR_GCG_LCLK_CTL1 [PCD 0xfd IOHC/IOAGR/SDPMUX/IOAPIC clock gating, default 0x1]
        Entry::rmw(0x17500004, 0x00010001, 0x00010001).when(Knob::SstClockGating, Cmp::Eq, 0x1), // ffdf9722 SST(NBIO0.SST0)::SST_CLOCK_CTL[0] [PCD 0x102 SST clock gating, default 0x1]
        Entry::rmw(0x17500004, 0x00010001, 0x00000000).when(Knob::SstClockGating, Cmp::Eq, 0x0), // ffdf9739 SST(NBIO0.SST0)::SST_CLOCK_CTL[0] [PCD 0x102 SST clock gating, default 0x1]
        Entry::rmw(0x17500004, 0x0000ff00, 0x0000f000).when(Knob::SstClockGating, Cmp::Eq, 0x1), // ffdf9750 SST(NBIO0.SST0)::SST_CLOCK_CTL[0] [PCD 0x102 SST clock gating, default 0x1]
        Entry::rmw(0x17500404, 0x00000010, 0x00000010).when(Knob::SstClockGating, Cmp::Eq, 0x1), // ffdf9767 SST(NBIO0.SST0)::SST_SION_WRAP_CFG_GCG_LCLK_CTL[0] [PCD 0x102 SST clock gating, default 0x1]
        Entry::rmw(0x17500404, 0x00000010, 0x00000000).when(Knob::SstClockGating, Cmp::Eq, 0x0), // ffdf977e SST(NBIO0.SST0)::SST_SION_WRAP_CFG_GCG_LCLK_CTL[0] [PCD 0x102 SST clock gating, default 0x1]
        Entry::rmw(0x0141e140, 0x000fffff, 0x00000000), // ffdf9795 NBIO0.NBIF0.ALT::NBIF_ALT_SION_CTL
        Entry::rmw(0x01403ba8, 0x00000001, 0x00000001).when(Knob::SyshubClockGating, Cmp::Eq, 0x1), // ffdf97a3 NBIO0.NBIF0.ALT::NBIF_ALT_NGDC_MGCG_CTL [PCD 0x104 SYSHUB (NBIF ALT) clock gating, default 0x1]
        Entry::rmw(0x01411020, 0x00000001, 0x00000001).when(Knob::SyshubClockGating, Cmp::Eq, 0x1), // ffdf97ba NBIO0.NBIF0.ALT::NBIF_ALT_MGCG_CTL_SHCLK [PCD 0x104 SYSHUB (NBIF ALT) clock gating, default 0x1]
        Entry::rmw(0x01811020, 0x00000001, 0x00000001).when(Knob::SyshubClockGating, Cmp::Eq, 0x1), // ffdf97d1 NBIO0.NBIF1.ALT::NBIF_ALT_MGCG_CTL_SHCLK [PCD 0x104 SYSHUB (NBIF ALT) clock gating, default 0x1]
        Entry::rmw(0x01410020, 0x00000001, 0x00000001).when(Knob::SyshubClockGating, Cmp::Eq, 0x1), // ffdf97e8 NBIO0.NBIF0.ALT::NBIF_ALT_MGCG_CTL_SCLK [PCD 0x104 SYSHUB (NBIF ALT) clock gating, default 0x1]
        Entry::rmw(0x01810020, 0x00000001, 0x00000001).when(Knob::SyshubClockGating, Cmp::Eq, 0x1), // ffdf97ff NBIO0.NBIF1.ALT::NBIF_ALT_MGCG_CTL_SCLK [PCD 0x104 SYSHUB (NBIF ALT) clock gating, default 0x1]
        Entry::rmw(0x1013a21c, 0x000003fe, 0x00000082), // ffdf9816 NBIO0.NBIF0::NBIF_MGCG_CTL_LCLK
        Entry::rmw(0x1053a21c, 0x000003fe, 0x00000082), // ffdf9824 NBIO0.NBIF1::NBIF_MGCG_CTL_LCLK
        Entry::rmw(0x1093a21c, 0x000003fe, 0x00000082), // ffdf9832 NBIO0.NBIF2::NBIF_MGCG_CTL_LCLK
        Entry::rmw(0x14300100, 0xe0000000, 0x00000000).when(Knob::IohcClockGating, Cmp::Eq, 0x1), // ffdf9840 IOAPIC0::IOAPIC_GCG_LCLK_CTL0 [PCD 0xfd IOHC/IOAGR/SDPMUX/IOAPIC clock gating, default 0x1]
        Entry::rmw(0x10135000, 0x000f0000, 0x00070000), // ffdf9857 NBIO0.NBIF0.DEV1.F0::NBIF_FUNC_STRAP0
        Entry::rmw(0x10135000, 0x00f00000, 0x00100000), // ffdf9865 NBIO0.NBIF0.DEV1.F0::NBIF_FUNC_STRAP0
        Entry::rmw(0x10136000, 0x000f0000, 0x00070000), // ffdf9873 NBIO0.NBIF0.DEV2.F0::NBIF_FUNC_STRAP0
        Entry::rmw(0x10136000, 0x00f00000, 0x00100000), // ffdf9881 NBIO0.NBIF0.DEV2.F0::NBIF_FUNC_STRAP0
        Entry::rmw(0x1013a124, 0xffffffff, 0x04040404), // ffdf988f NBIO0.NBIF0::NBIF_GMI_WRR_WEIGHT2
        Entry::rmw(0x1013a128, 0xffffffff, 0x04040404), // ffdf989d NBIO0.NBIF0::NBIF_GMI_WRR_WEIGHT3
        Entry::rmw(0x1053a124, 0xffffffff, 0x04040404), // ffdf98ab NBIO0.NBIF1::NBIF_GMI_WRR_WEIGHT2
        Entry::rmw(0x1053a128, 0xffffffff, 0x04040404), // ffdf98b9 NBIO0.NBIF1::NBIF_GMI_WRR_WEIGHT3
        Entry::rmw(0x1093a124, 0xffffffff, 0x04040404), // ffdf98c7 NBIO0.NBIF2::NBIF_GMI_WRR_WEIGHT2
        Entry::rmw(0x1093a128, 0xffffffff, 0x04040404), // ffdf98d5 NBIO0.NBIF2::NBIF_GMI_WRR_WEIGHT3
        Entry::rmw(0x01410008, 0x00010000, 0x00010000), // ffdf98e3 NBIO0.NBIF0.ALT::NBIF_ALT_BGEN_BYP_SOC
        Entry::rmw(0x01403b40, 0x00000200, 0x00000000), // ffdf98f1
        Entry::rmw(0x01803b40, 0x00000200, 0x00000000), // ffdf98ff
        Entry::rmw(0x01403b44, 0x00000200, 0x00000200), // ffdf990d
        Entry::rmw(0x01803b44, 0x00000200, 0x00000200), // ffdf991b
        Entry::rmw(0x01403b48, 0x00000200, 0x00000000), // ffdf9929
        Entry::rmw(0x01803b48, 0x00000200, 0x00000000), // ffdf9937
        Entry::rmw(0x01803b4c, 0x00000200, 0x00000200), // ffdf9945
        Entry::rmw(0x10134010, 0x00400000, 0x00400000), // ffdf9953 NBIO0.NBIF0.DEV0.F0::NBIF_FUNC_STRAP4
        Entry::rmw(0x10134210, 0x00400000, 0x00400000), // ffdf9961 NBIO0.NBIF0.DEV0.F1::NBIF_FUNC_STRAP4
        Entry::rmw(0x10134410, 0x00400000, 0x00400000), // ffdf996f NBIO0.NBIF0.DEV0.F2::NBIF_FUNC_STRAP4
        Entry::rmw(0x10134610, 0x00400000, 0x00400000), // ffdf997d NBIO0.NBIF0.DEV0.F3::NBIF_FUNC_STRAP4
        Entry::rmw(0x10134810, 0x00400000, 0x00400000), // ffdf998b NBIO0.NBIF0.DEV0.F4::NBIF_FUNC_STRAP4
        Entry::rmw(0x10134a10, 0x00400000, 0x00400000), // ffdf9999 NBIO0.NBIF0.DEV0.F5::NBIF_FUNC_STRAP4
        Entry::rmw(0x10134c10, 0x00400000, 0x00400000), // ffdf99a7 NBIO0.NBIF0.DEV0.F6::NBIF_FUNC_STRAP4
        Entry::rmw(0x10135010, 0x00400000, 0x00400000), // ffdf99b5 NBIO0.NBIF0.DEV1.F0::NBIF_FUNC_STRAP4
        Entry::rmw(0x10136010, 0x00400000, 0x00400000), // ffdf99c3 NBIO0.NBIF0.DEV2.F0::NBIF_FUNC_STRAP4
        Entry::rmw(0x1013400c, 0x00000001, 0x00000000), // ffdf99d1 NBIO0.NBIF0.DEV0.F0::NBIF_FUNC_STRAP3
        Entry::rmw(0x1013420c, 0x00000001, 0x00000000), // ffdf99df NBIO0.NBIF0.DEV0.F1::NBIF_FUNC_STRAP3
        Entry::rmw(0x1013440c, 0x00000001, 0x00000000), // ffdf99ed NBIO0.NBIF0.DEV0.F2::NBIF_FUNC_STRAP3
        Entry::rmw(0x10131008, 0x00002000, 0x00000000), // ffdf99fb NBIO0.NBIF0::NBIF_PORT_STRAP2[0]
        Entry::rmw(0x10534010, 0x00400000, 0x00400000), // ffdf9a09 NBIO0.NBIF1.DEV0.F0::NBIF_FUNC_STRAP4
        Entry::rmw(0x10534210, 0x00400000, 0x00400000), // ffdf9a17 NBIO0.NBIF1.DEV0.F1::NBIF_FUNC_STRAP4
        Entry::rmw(0x10534410, 0x00400000, 0x00400000), // ffdf9a25 NBIO0.NBIF1.DEV0.F2::NBIF_FUNC_STRAP4
        Entry::rmw(0x10534610, 0x00400000, 0x00400000), // ffdf9a33 NBIO0.NBIF1.DEV0.F3::NBIF_FUNC_STRAP4
        Entry::rmw(0x10534810, 0x00400000, 0x00400000), // ffdf9a41 NBIO0.NBIF1.DEV0.F4::NBIF_FUNC_STRAP4
        Entry::rmw(0x10534a10, 0x00400000, 0x00400000), // ffdf9a4f NBIO0.NBIF1.DEV0.F5::NBIF_FUNC_STRAP4
        Entry::rmw(0x10534c10, 0x00400000, 0x00400000), // ffdf9a5d NBIO0.NBIF1.DEV0.F6::NBIF_FUNC_STRAP4
        Entry::rmw(0x10535010, 0x00400000, 0x00400000), // ffdf9a6b NBIO0.NBIF1.DEV1.F0::NBIF_FUNC_STRAP4
        Entry::rmw(0x10536010, 0x00400000, 0x00400000), // ffdf9a79 NBIO0.NBIF1.DEV2.F0::NBIF_FUNC_STRAP4
        Entry::rmw(0x1053400c, 0x00000001, 0x00000000), // ffdf9a87 NBIO0.NBIF1.DEV0.F0::NBIF_FUNC_STRAP3
        Entry::rmw(0x1053420c, 0x00000001, 0x00000000), // ffdf9a95 NBIO0.NBIF1.DEV0.F1::NBIF_FUNC_STRAP3
        Entry::rmw(0x1053440c, 0x00000001, 0x00000000), // ffdf9aa3 NBIO0.NBIF1.DEV0.F2::NBIF_FUNC_STRAP3
        Entry::rmw(0x1053460c, 0x00000001, 0x00000000), // ffdf9ab1 NBIO0.NBIF1.DEV0.F3::NBIF_FUNC_STRAP3
        Entry::rmw(0x1053480c, 0x00000001, 0x00000000), // ffdf9abf NBIO0.NBIF1.DEV0.F4::NBIF_FUNC_STRAP3
        Entry::rmw(0x10531008, 0x00002000, 0x00000000), // ffdf9acd NBIO0.NBIF1::NBIF_PORT_STRAP2[0]
        Entry::rmw(0x1053500c, 0x00000001, 0x00000000), // ffdf9adb NBIO0.NBIF1.DEV1.F0::NBIF_FUNC_STRAP3
        Entry::rmw(0x10531208, 0x00002000, 0x00000000), // ffdf9ae9 NBIO0.NBIF1::NBIF_PORT_STRAP2[1]
        Entry::rmw(0x1053600c, 0x00000001, 0x00000000), // ffdf9af7 NBIO0.NBIF1.DEV2.F0::NBIF_FUNC_STRAP3
        Entry::rmw(0x10531408, 0x00002000, 0x00000000), // ffdf9b05 NBIO0.NBIF1::NBIF_PORT_STRAP2[2]
        Entry::rmw(0x10934010, 0x00400000, 0x00400000), // ffdf9b13 NBIO0.NBIF2.DEV0.F0::NBIF_FUNC_STRAP4
        Entry::rmw(0x10934210, 0x00400000, 0x00400000), // ffdf9b21 NBIO0.NBIF2.DEV0.F1::NBIF_FUNC_STRAP4
        Entry::rmw(0x10934410, 0x00400000, 0x00400000), // ffdf9b2f NBIO0.NBIF2.DEV0.F2::NBIF_FUNC_STRAP4
        Entry::rmw(0x10934610, 0x00400000, 0x00400000), // ffdf9b3d NBIO0.NBIF2.DEV0.F3::NBIF_FUNC_STRAP4
        Entry::rmw(0x10934810, 0x00400000, 0x00400000), // ffdf9b4b NBIO0.NBIF2.DEV0.F4::NBIF_FUNC_STRAP4
        Entry::rmw(0x10934a10, 0x00400000, 0x00400000), // ffdf9b59 NBIO0.NBIF2.DEV0.F5::NBIF_FUNC_STRAP4
        Entry::rmw(0x10934c10, 0x00400000, 0x00400000), // ffdf9b67 NBIO0.NBIF2.DEV0.F6::NBIF_FUNC_STRAP4
        Entry::rmw(0x10935010, 0x00400000, 0x00400000), // ffdf9b75 NBIO0.NBIF2.DEV1.F0::NBIF_FUNC_STRAP4
        Entry::rmw(0x10936010, 0x00400000, 0x00400000), // ffdf9b83 NBIO0.NBIF2.DEV2.F0::NBIF_FUNC_STRAP4
        Entry::rmw(0x13b3c004, 0x00040000, 0x00040000), // ffdf9b91 IOHC0.SB::IOHCDEV_SB_BRIDGE_CTL
        Entry::rmw(0x13b38004, 0x00040000, 0x00040000), // ffdf9b9f IOHC0.NBIF0::IOHCDEV_NBIF_BRIDGE_CTL[0]
        Entry::rmw(0x13b39004, 0x00040000, 0x00040000), // ffdf9bad IOHC0.NBIF1::IOHCDEV_NBIF_BRIDGE_CTL[0]
        Entry::rmw(0x13b39404, 0x00040000, 0x00040000), // ffdf9bbb IOHC0.NBIF1::IOHCDEV_NBIF_BRIDGE_CTL[1]
        Entry::rmw(0x13b39804, 0x00040000, 0x00040000), // ffdf9bc9 IOHC0.NBIF1::IOHCDEV_NBIF_BRIDGE_CTL[2]
        Entry::rmw(0x1093400c, 0x00000001, 0x00000000), // ffdf9bd7 NBIO0.NBIF2.DEV0.F0::NBIF_FUNC_STRAP3
        Entry::rmw(0x1093420c, 0x00000001, 0x00000000), // ffdf9be5 NBIO0.NBIF2.DEV0.F1::NBIF_FUNC_STRAP3
        Entry::rmw(0x1093440c, 0x00000001, 0x00000000), // ffdf9bf3 NBIO0.NBIF2.DEV0.F2::NBIF_FUNC_STRAP3
        Entry::rmw(0x1013a220, 0x00000001, 0x00000001), // ffdf9c01 NBIO0.NBIF0::NBIF_DS_CTL_LCLK
        Entry::rmw(0x1053a220, 0x00000001, 0x00000001), // ffdf9c0f NBIO0.NBIF1::NBIF_DS_CTL_LCLK
        Entry::rmw(0x1093a220, 0x00000001, 0x00000001), // ffdf9c1d NBIO0.NBIF2::NBIF_DS_CTL_LCLK
        Entry::rmw(0x10131804, 0x00000010, 0x00000010), // ffdf9c2b
        Entry::rmw(0x10531804, 0x00000010, 0x00000010), // ffdf9c39
        Entry::rmw(0x10931804, 0x00000010, 0x00000010), // ffdf9c47
        Entry::rmw(0x01410000, 0x80000000, 0x80000000), // ffdf9c55 NBIO0.NBIF0.ALT::NBIF_ALT_DS_CTL_SOCCLK
        Entry::rmw(0x01810000, 0x80000000, 0x80000000), // ffdf9c63 NBIO0.NBIF1.ALT::NBIF_ALT_DS_CTL_SOCCLK
        Entry::rmw(0x1013100c, 0x00000080, 0x00000080), // ffdf9c71 NBIO0.NBIF0::NBIF_PORT_STRAP3[0]
        Entry::rmw(0x1053100c, 0x00000080, 0x00000080), // ffdf9c7f NBIO0.NBIF1::NBIF_PORT_STRAP3[0]
        Entry::rmw(0x1093100c, 0x00000080, 0x00000080), // ffdf9c8d NBIO0.NBIF2::NBIF_PORT_STRAP3[0]
        Entry::rmw(0x1013120c, 0x00000080, 0x00000080), // ffdf9c9b NBIO0.NBIF0::NBIF_PORT_STRAP3[1]
        Entry::rmw(0x1053120c, 0x00000080, 0x00000080), // ffdf9ca9 NBIO0.NBIF1::NBIF_PORT_STRAP3[1]
        Entry::rmw(0x1093120c, 0x00000080, 0x00000080), // ffdf9cb7 NBIO0.NBIF2::NBIF_PORT_STRAP3[1]
        Entry::rmw(0x1013140c, 0x00000080, 0x00000080), // ffdf9cc5 NBIO0.NBIF0::NBIF_PORT_STRAP3[2]
        Entry::rmw(0x1053140c, 0x00000080, 0x00000080), // ffdf9cd3 NBIO0.NBIF1::NBIF_PORT_STRAP3[2]
        Entry::rmw(0x1093140c, 0x00000080, 0x00000080), // ffdf9ce1 NBIO0.NBIF2::NBIF_PORT_STRAP3[2]
    ];

    /// `ssp.iommu`: 51 records. Every NBIO quadrant (`AmdNbioIOMMUSSPPei`).
    ///
    /// rome-s8030-v404 AmdNbioIOMMUSSPPei fd022ae6-cf36-42f8-e360-2309237257b9, PE sha256 af8393d1ce532bef…,
    /// table VA 0xffdf11c0, observed bytes.
    pub static IOMMU: &[Entry] = &[
        Entry::rmw(0x13f0007c, 0x00000007, 0x00000000), // ffdf11c0 IOMMUL2::D0F2x7C (PPR 55570)
        Entry::rmw(0x13f00050, 0x00400000, 0x00000000), // ffdf11ce IOMMUL2::IOMMU_CAP_MISC (D0F2x50) (PPR 55570)
        Entry::rmw(0x147000c8, 0x00000005, 0x00000005), // ffdf11dc IOMMUL1@0x14700000::L1_CNTRL_4 (PPR 55570)
        Entry::rmw(0x14b000c8, 0x00000005, 0x00000005), // ffdf11ea IOMMUL1@0x14b00000::L1_CNTRL_4 (PPR 55570)
        Entry::rmw(0x14f000c8, 0x00000005, 0x00000005), // ffdf11f8 IOMMUL1@0x14f00000::L1_CNTRL_4 (PPR 55570)
        Entry::rmw(0x153000c8, 0x00000005, 0x00000005), // ffdf1206 IOMMUL1@0x15300000::L1_CNTRL_4 (PPR 55570)
        Entry::rmw(0x1470001c, 0x00021040, 0x00001040), // ffdf1214 IOMMUL1@0x14700000::L1_MISC_CNTRL_1 (PPR 55570)
        Entry::rmw(0x14b0001c, 0x00021040, 0x00001040), // ffdf1222 IOMMUL1@0x14b00000::L1_MISC_CNTRL_1 (PPR 55570)
        Entry::rmw(0x14f0001c, 0x00021040, 0x00001040), // ffdf1230 IOMMUL1@0x14f00000::L1_MISC_CNTRL_1 (PPR 55570)
        Entry::rmw(0x1530001c, 0x00021040, 0x00001040), // ffdf123e IOMMUL1@0x15300000::L1_MISC_CNTRL_1 (PPR 55570)
        Entry::rmw(0x1470009c, 0x00000006, 0x00000006), // ffdf124c IOMMUL1@0x14700000::L1_FEATURE_CNTRL (PPR 55570)
        Entry::rmw(0x14b0009c, 0x00000006, 0x00000006), // ffdf125a IOMMUL1@0x14b00000::L1_FEATURE_CNTRL (PPR 55570)
        Entry::rmw(0x14f0009c, 0x00000006, 0x00000006), // ffdf1268 IOMMUL1@0x14f00000::L1_FEATURE_CNTRL (PPR 55570)
        Entry::rmw(0x1530009c, 0x00000006, 0x00000006), // ffdf1276 IOMMUL1@0x15300000::L1_FEATURE_CNTRL (PPR 55570)
        Entry::rmw(0x14700038, 0x1f000000, 0x19000000), // ffdf1284 IOMMUL1@0x14700000::L1_CNTRL_2 (PPR 55570)
        Entry::rmw(0x14b00038, 0x1f000000, 0x19000000), // ffdf1292 IOMMUL1@0x14b00000::L1_CNTRL_2 (PPR 55570)
        Entry::rmw(0x14f00038, 0x1f000000, 0x19000000), // ffdf12a0 IOMMUL1@0x14f00000::L1_CNTRL_2 (PPR 55570)
        Entry::rmw(0x15300038, 0x1f000000, 0x19000000), // ffdf12ae IOMMUL1@0x15300000::L1_CNTRL_2 (PPR 55570)
        Entry::rmw(0x147000d4, 0x00000001, 0x00000001), // ffdf12bc IOMMUL1@0x14700000::L1_SDP_CLKREQ_CNTRL (PPR 55570)
        Entry::rmw(0x14b000d4, 0x00000001, 0x00000001), // ffdf12ca IOMMUL1@0x14b00000::L1_SDP_CLKREQ_CNTRL (PPR 55570)
        Entry::rmw(0x14f000d4, 0x00000001, 0x00000001), // ffdf12d8 IOMMUL1@0x14f00000::L1_SDP_CLKREQ_CNTRL (PPR 55570)
        Entry::rmw(0x153000d4, 0x00000001, 0x00000001), // ffdf12e6 IOMMUL1@0x15300000::L1_SDP_CLKREQ_CNTRL (PPR 55570)
        Entry::rmw(0x13f01200, 0x00000001, 0x00000001), // ffdf12f4 IOMMUL2::L2_ERR_RULE_CONTROL_0 (PPR 55570)
        Entry::rmw(0x157000c0, 0x00000001, 0x00000001), // ffdf1302
        Entry::rmw(0x157000d0, 0x00007f7f, 0x00004949), // ffdf1310 IOMMUL2::L2_L2A_PGSIZE_CONTROL (PPR 55570)
        Entry::rmw(0x13f01250, 0x00007f7f, 0x00004949), // ffdf131e IOMMUL2::L2_L2B_PGSIZE_CONTROL (PPR 55570)
        Entry::rmw(0x13f01130, 0x0007f000, 0x00049000), // ffdf132c IOMMUL2::L2_CONTROL_5 (PPR 55570)
        Entry::rmw(0x13f0111c, 0x00000007, 0x00000005), // ffdf133a
        Entry::rmw(0x13f01158, 0x00000006, 0x00000002), // ffdf1348 IOMMUL2::L2_CP_CONTROL (PPR 55570)
        Entry::rmw(0x13f0114c, 0x00000001, 0x00000000), // ffdf1356 IOMMUL2::L2B_UPDATE_FILTER_CNTL (PPR 55570)
        Entry::rmw(0x15700088, 0x00000001, 0x00000000), // ffdf1364 IOMMUL2::L2A_UPDATE_FILTER_CNTL (PPR 55570)
        Entry::rmw(0x13f01150, 0x02007140, 0x02007140), // ffdf1372 IOMMUL2::L2_TW_CONTROL (PPR 55570)
        Entry::rmw(0x13f01150, 0x00010000, 0x00010000).when(Knob::IommuL2TwBit16, Cmp::Eq, 0x1), // ffdf1380 IOMMUL2::L2_TW_CONTROL (PPR 55570) [PCD 0xfb IOMMU L2_TW_CONTROL bit16, default 0x1]
        Entry::rmw(0x1470001c, 0x70000000, 0x70000000), // ffdf1397 IOMMUL1@0x14700000::L1_MISC_CNTRL_1 (PPR 55570)
        Entry::rmw(0x14b0001c, 0x70000000, 0x70000000), // ffdf13a5 IOMMUL1@0x14b00000::L1_MISC_CNTRL_1 (PPR 55570)
        Entry::rmw(0x1530001c, 0x70000000, 0x70000000), // ffdf13b3 IOMMUL1@0x15300000::L1_MISC_CNTRL_1 (PPR 55570)
        Entry::rmw(0x14f0001c, 0x70000000, 0x70000000), // ffdf13c1 IOMMUL1@0x14f00000::L1_MISC_CNTRL_1 (PPR 55570)
        Entry::rmw(0x157000cc, 0x00000007, 0x00000000).when(Knob::IommuL2ClockGating, Cmp::Eq, 0x1), // ffdf13cf IOMMUL2::L2_L2A_CK_GATE_CONTROL (PPR 55570) [PCD 0xfa IOMMU L2 clock gating, default 0x1]
        Entry::rmw(0x157000cc, 0x00000007, 0x00000007).when(Knob::IommuL2ClockGating, Cmp::Eq, 0x0), // ffdf13e6 IOMMUL2::L2_L2A_CK_GATE_CONTROL (PPR 55570) [PCD 0xfa IOMMU L2 clock gating, default 0x1]
        Entry::rmw(0x13f01240, 0x0000000f, 0x00000000).when(Knob::IommuL2ClockGating, Cmp::Eq, 0x1), // ffdf13fd IOMMUL2::L2_L2B_CK_GATE_CONTROL (PPR 55570) [PCD 0xfa IOMMU L2 clock gating, default 0x1]
        Entry::rmw(0x13f01240, 0x0000000f, 0x0000000f).when(Knob::IommuL2ClockGating, Cmp::Eq, 0x0), // ffdf1414 IOMMUL2::L2_L2B_CK_GATE_CONTROL (PPR 55570) [PCD 0xfa IOMMU L2 clock gating, default 0x1]
        Entry::rmw(0x153000cc, 0x807fff70, 0x80107f70).when(Knob::IommuL1ClockGating, Cmp::Eq, 0x1), // ffdf142b IOMMUL1@0x15300000::L1_CLKCNTRL_0 (PPR 55570) [PCD 0xf9 IOMMU L1 clock gating, default 0x1]
        Entry::rmw(0x153000cc, 0x807fff70, 0x00000000).when(Knob::IommuL1ClockGating, Cmp::Eq, 0x0), // ffdf1442 IOMMUL1@0x15300000::L1_CLKCNTRL_0 (PPR 55570) [PCD 0xf9 IOMMU L1 clock gating, default 0x1]
        Entry::rmw(0x14f000cc, 0x807fff70, 0x80107f70).when(Knob::IommuL1ClockGating, Cmp::Eq, 0x1), // ffdf1459 IOMMUL1@0x14f00000::L1_CLKCNTRL_0 (PPR 55570) [PCD 0xf9 IOMMU L1 clock gating, default 0x1]
        Entry::rmw(0x14f000cc, 0x807fff70, 0x00000000).when(Knob::IommuL1ClockGating, Cmp::Eq, 0x0), // ffdf1470 IOMMUL1@0x14f00000::L1_CLKCNTRL_0 (PPR 55570) [PCD 0xf9 IOMMU L1 clock gating, default 0x1]
        Entry::rmw(0x147000cc, 0x807fff70, 0x80107f70).when(Knob::IommuL1ClockGating, Cmp::Eq, 0x1), // ffdf1487 IOMMUL1@0x14700000::L1_CLKCNTRL_0 (PPR 55570) [PCD 0xf9 IOMMU L1 clock gating, default 0x1]
        Entry::rmw(0x147000cc, 0x807fff70, 0x00000000).when(Knob::IommuL1ClockGating, Cmp::Eq, 0x0), // ffdf149e IOMMUL1@0x14700000::L1_CLKCNTRL_0 (PPR 55570) [PCD 0xf9 IOMMU L1 clock gating, default 0x1]
        Entry::rmw(0x14b000cc, 0x807fff70, 0x80107f70).when(Knob::IommuL1ClockGating, Cmp::Eq, 0x1), // ffdf14b5 IOMMUL1@0x14b00000::L1_CLKCNTRL_0 (PPR 55570) [PCD 0xf9 IOMMU L1 clock gating, default 0x1]
        Entry::rmw(0x14b000cc, 0x807fff70, 0x00000000).when(Knob::IommuL1ClockGating, Cmp::Eq, 0x0), // ffdf14cc IOMMUL1@0x14b00000::L1_CLKCNTRL_0 (PPR 55570) [PCD 0xf9 IOMMU L1 clock gating, default 0x1]
        Entry::rmw(0x13b10034, 0x00000001, 0x00000000).when(Knob::IommuEnable, Cmp::Eq, 0x0), // ffdf14e3 [PCD 0x32 IOMMU enable, default 0x1]
        Entry::rmw(0x153000dc, 0x00000020, 0x00000020).when(Knob::IommuXtGa, Cmp::Eq, 0x1), // ffdf14fa [PCD 0xe IOMMU XT/GA EFR shadow + L1 IOAGR 0xdc bit5, default 0x0]
    ];

    /// `ssp.am4`: 28 records. Package class 4 (AM4) instead of `SOCKET`: never selected on SP3.
    ///
    /// rome-s8030-v404 AmdNbioBaseSspPei a67a75d2-ccce-49c1-1bcd-61c310527e89, PE sha256 3fbb3004059d7868…,
    /// table VA 0xffdf9cf0, observed bytes.
    pub static SOCKET_AM4: &[Entry] = &[
        Entry::rmw(0x10134200, 0x10000000, 0x00000000), // ffdf9cf0 NBIO0.NBIF0.DEV0.F1::NBIF_FUNC_STRAP0
        Entry::rmw(0x1013a008, 0x00000002, 0x00000000), // ffdf9cfe NBIO0.NBIF0::NBIF_INTR_LINE_EN
        Entry::rmw(0x10134400, 0x10000000, 0x00000000), // ffdf9d0c NBIO0.NBIF0.DEV0.F2::NBIF_FUNC_STRAP0
        Entry::rmw(0x1013a008, 0x00000004, 0x00000000), // ffdf9d1a NBIO0.NBIF0::NBIF_INTR_LINE_EN
        Entry::rmw(0x10534800, 0x10000000, 0x10000000), // ffdf9d28 NBIO0.NBIF1.DEV0.F4::NBIF_FUNC_STRAP0
        Entry::rmw(0x1053a008, 0x00000010, 0x00000010), // ffdf9d36 NBIO0.NBIF1::NBIF_INTR_LINE_EN
        Entry::rmw(0x10534400, 0x10000000, 0x00000000), // ffdf9d44 NBIO0.NBIF1.DEV0.F2::NBIF_FUNC_STRAP0
        Entry::rmw(0x1053a008, 0x00000004, 0x00000000), // ffdf9d52 NBIO0.NBIF1::NBIF_INTR_LINE_EN
        Entry::rmw(0x10534200, 0x10000000, 0x00000000), // ffdf9d60 NBIO0.NBIF1.DEV0.F1::NBIF_FUNC_STRAP0
        Entry::rmw(0x1053a008, 0x00000002, 0x00000000), // ffdf9d6e NBIO0.NBIF1::NBIF_INTR_LINE_EN
        Entry::rmw(0x1053a008, 0x00000008, 0x00000008), // ffdf9d7c NBIO0.NBIF1::NBIF_INTR_LINE_EN
        Entry::rmw(0x10535000, 0x10000000, 0x10000000), // ffdf9d8a NBIO0.NBIF1.DEV1.F0::NBIF_FUNC_STRAP0
        Entry::rmw(0x1053a008, 0x00000100, 0x00000100), // ffdf9d98 NBIO0.NBIF1::NBIF_INTR_LINE_EN
        Entry::rmw(0x10536000, 0x10000000, 0x10000000), // ffdf9da6 NBIO0.NBIF1.DEV2.F0::NBIF_FUNC_STRAP0
        Entry::rmw(0x1053a008, 0x00010000, 0x00010000), // ffdf9db4 NBIO0.NBIF1::NBIF_INTR_LINE_EN
        Entry::rmw(0x13b31004, 0x00000004, 0x00000004), // ffdf9dc2 IOHC0.PCIE0::IOHCDEV_PCIE_BRIDGE_CTL[0]
        Entry::rmw(0x13b31404, 0x00000004, 0x00000004), // ffdf9dd0 IOHC0.PCIE0::IOHCDEV_PCIE_BRIDGE_CTL[1]
        Entry::rmw(0x13b31004, 0x00000001, 0x00000001), // ffdf9dde IOHC0.PCIE0::IOHCDEV_PCIE_BRIDGE_CTL[0]
        Entry::rmw(0x13b31404, 0x00000001, 0x00000001), // ffdf9dec IOHC0.PCIE0::IOHCDEV_PCIE_BRIDGE_CTL[1]
        Entry::rmw(0x17100004, 0x00010001, 0x00010001).when(Knob::SstClockGating, Cmp::Eq, 0x1), // ffdf9dfa [PCD 0x102 SST clock gating, default 0x1]
        Entry::rmw(0x17100004, 0x00010001, 0x00000000).when(Knob::SstClockGating, Cmp::Eq, 0x0), // ffdf9e11 [PCD 0x102 SST clock gating, default 0x1]
        Entry::rmw(0x17100004, 0x0000ff00, 0x0000f000).when(Knob::SstClockGating, Cmp::Eq, 0x1), // ffdf9e28 [PCD 0x102 SST clock gating, default 0x1]
        Entry::rmw(0x17100404, 0x00000010, 0x00000010).when(Knob::SstClockGating, Cmp::Eq, 0x1), // ffdf9e3f [PCD 0x102 SST clock gating, default 0x1]
        Entry::rmw(0x17100404, 0x00000010, 0x00000000).when(Knob::SstClockGating, Cmp::Eq, 0x0), // ffdf9e56 [PCD 0x102 SST clock gating, default 0x1]
        Entry::rmw(0x1013a21c, 0x00000001, 0x00000001).when(Knob::NbifClockGating, Cmp::Eq, 0x1), // ffdf9e6d NBIO0.NBIF0::NBIF_MGCG_CTL_LCLK [PCD 0x103 NBIF clock gating (0x3a21c bit0), default 0x1]
        Entry::rmw(0x1053a21c, 0x00000001, 0x00000001).when(Knob::NbifClockGating, Cmp::Eq, 0x1), // ffdf9e84 NBIO0.NBIF1::NBIF_MGCG_CTL_LCLK [PCD 0x103 NBIF clock gating (0x3a21c bit0), default 0x1]
        Entry::rmw(0x1093a21c, 0x00000001, 0x00000001).when(Knob::NbifClockGating, Cmp::Eq, 0x1), // ffdf9e9b NBIO0.NBIF2::NBIF_MGCG_CTL_LCLK [PCD 0x103 NBIF clock gating (0x3a21c bit0), default 0x1]
        Entry::rmw(0x01803ba8, 0x00000001, 0x00000001).when(Knob::SyshubClockGating, Cmp::Eq, 0x1), // ffdf9eb2 NBIO0.NBIF1.ALT::NBIF_ALT_NGDC_MGCG_CTL [PCD 0x104 SYSHUB (NBIF ALT) clock gating, default 0x1]
    ];
}

pub mod milan {
    use crate::nbio::table::{Cmp, Entry, Knob};

    /// `gn.socket`: 138 records. First NBIO of each socket, with quadrant 0 (absolute addresses for all four).
    ///
    /// milan-s8030-v404 AmdNbioBaseGnPei 0ca995f8-17d4-4402-bd37-ee4da6229751, PE sha256 fb16429423b69dd6…,
    /// table VA 0xffd23b40, observed bytes.
    pub static SOCKET: &[Entry] = &[
        Entry::rmw(0x10134200, 0x10000000, 0x00000000), // ffd23b40 NBIO0.NBIF0.DEV0.F1::NBIF_FUNC_STRAP0
        Entry::rmw(0x1013a008, 0x00000002, 0x00000000), // ffd23b4e NBIO0.NBIF0::NBIF_INTR_LINE_EN
        Entry::rmw(0x10534800, 0x10000000, 0x00000000), // ffd23b5c NBIO0.NBIF1.DEV0.F4::NBIF_FUNC_STRAP0
        Entry::rmw(0x1053a008, 0x00000010, 0x00000000), // ffd23b6a NBIO0.NBIF1::NBIF_INTR_LINE_EN
        Entry::rmw(0x10534200, 0x10000000, 0x00000000), // ffd23b78 NBIO0.NBIF1.DEV0.F1::NBIF_FUNC_STRAP0
        Entry::rmw(0x1053a008, 0x00000002, 0x00000000), // ffd23b86 NBIO0.NBIF1::NBIF_INTR_LINE_EN
        Entry::rmw(0x10134400, 0x10000000, 0x10000000).when(Knob::Ptdma, Cmp::Eq, 0x1), // ffd23b94 NBIO0.NBIF0.DEV0.F2::NBIF_FUNC_STRAP0 [PCD 0xb5 PTDMA functions enable, default 0x1]
        Entry::rmw(0x10134400, 0x10000000, 0x00000000).when(Knob::Ptdma, Cmp::Eq, 0x0), // ffd23bab NBIO0.NBIF0.DEV0.F2::NBIF_FUNC_STRAP0 [PCD 0xb5 PTDMA functions enable, default 0x1]
        Entry::rmw(0x10534400, 0x10000000, 0x10000000).when(Knob::Ptdma, Cmp::Eq, 0x1), // ffd23bc2 NBIO0.NBIF1.DEV0.F2::NBIF_FUNC_STRAP0 [PCD 0xb5 PTDMA functions enable, default 0x1]
        Entry::rmw(0x10534400, 0x10000000, 0x00000000).when(Knob::Ptdma, Cmp::Eq, 0x0), // ffd23bd9 NBIO0.NBIF1.DEV0.F2::NBIF_FUNC_STRAP0 [PCD 0xb5 PTDMA functions enable, default 0x1]
        Entry::rmw(0x10234400, 0x10000000, 0x10000000).when(Knob::Ptdma, Cmp::Eq, 0x1), // ffd23bf0 NBIO1.NBIF0.DEV0.F2::NBIF_FUNC_STRAP0 [PCD 0xb5 PTDMA functions enable, default 0x1]
        Entry::rmw(0x10234400, 0x10000000, 0x00000000).when(Knob::Ptdma, Cmp::Eq, 0x0), // ffd23c07 NBIO1.NBIF0.DEV0.F2::NBIF_FUNC_STRAP0 [PCD 0xb5 PTDMA functions enable, default 0x1]
        Entry::rmw(0x10634400, 0x10000000, 0x10000000).when(Knob::Ptdma, Cmp::Eq, 0x1), // ffd23c1e NBIO1.NBIF1.DEV0.F2::NBIF_FUNC_STRAP0 [PCD 0xb5 PTDMA functions enable, default 0x1]
        Entry::rmw(0x10634400, 0x10000000, 0x00000000).when(Knob::Ptdma, Cmp::Eq, 0x0), // ffd23c35 NBIO1.NBIF1.DEV0.F2::NBIF_FUNC_STRAP0 [PCD 0xb5 PTDMA functions enable, default 0x1]
        Entry::rmw(0x10334400, 0x10000000, 0x10000000).when(Knob::Ptdma, Cmp::Eq, 0x1), // ffd23c4c NBIO2.NBIF0.DEV0.F2::NBIF_FUNC_STRAP0 [PCD 0xb5 PTDMA functions enable, default 0x1]
        Entry::rmw(0x10334400, 0x10000000, 0x00000000).when(Knob::Ptdma, Cmp::Eq, 0x0), // ffd23c63 NBIO2.NBIF0.DEV0.F2::NBIF_FUNC_STRAP0 [PCD 0xb5 PTDMA functions enable, default 0x1]
        Entry::rmw(0x10734400, 0x10000000, 0x10000000).when(Knob::Ptdma, Cmp::Eq, 0x1), // ffd23c7a NBIO2.NBIF1.DEV0.F2::NBIF_FUNC_STRAP0 [PCD 0xb5 PTDMA functions enable, default 0x1]
        Entry::rmw(0x10734400, 0x10000000, 0x00000000).when(Knob::Ptdma, Cmp::Eq, 0x0), // ffd23c91 NBIO2.NBIF1.DEV0.F2::NBIF_FUNC_STRAP0 [PCD 0xb5 PTDMA functions enable, default 0x1]
        Entry::rmw(0x10434400, 0x10000000, 0x10000000).when(Knob::Ptdma, Cmp::Eq, 0x1), // ffd23ca8 NBIO3.NBIF0.DEV0.F2::NBIF_FUNC_STRAP0 [PCD 0xb5 PTDMA functions enable, default 0x1]
        Entry::rmw(0x10434400, 0x10000000, 0x00000000).when(Knob::Ptdma, Cmp::Eq, 0x0), // ffd23cbf NBIO3.NBIF0.DEV0.F2::NBIF_FUNC_STRAP0 [PCD 0xb5 PTDMA functions enable, default 0x1]
        Entry::rmw(0x10834400, 0x10000000, 0x10000000).when(Knob::Ptdma, Cmp::Eq, 0x1), // ffd23cd6 NBIO3.NBIF1.DEV0.F2::NBIF_FUNC_STRAP0 [PCD 0xb5 PTDMA functions enable, default 0x1]
        Entry::rmw(0x10834400, 0x10000000, 0x00000000).when(Knob::Ptdma, Cmp::Eq, 0x0), // ffd23ced NBIO3.NBIF1.DEV0.F2::NBIF_FUNC_STRAP0 [PCD 0xb5 PTDMA functions enable, default 0x1]
        Entry::rmw(0x1053a008, 0x00000004, 0x00000004), // ffd23d04 NBIO0.NBIF1::NBIF_INTR_LINE_EN
        Entry::rmw(0x1013a008, 0x00000004, 0x00000004), // ffd23d12 NBIO0.NBIF0::NBIF_INTR_LINE_EN
        Entry::rmw(0x10534600, 0x10000000, 0x00000000), // ffd23d20 NBIO0.NBIF1.DEV0.F3::NBIF_FUNC_STRAP0
        Entry::rmw(0x1053a008, 0x00000008, 0x00000000), // ffd23d2e NBIO0.NBIF1::NBIF_INTR_LINE_EN
        Entry::rmw(0x10535000, 0x10000000, 0x00000000), // ffd23d3c NBIO0.NBIF1.DEV1.F0::NBIF_FUNC_STRAP0
        Entry::rmw(0x1053a008, 0x00000100, 0x00000000), // ffd23d4a NBIO0.NBIF1::NBIF_INTR_LINE_EN
        Entry::rmw(0x10536000, 0x10000000, 0x00000000), // ffd23d58 NBIO0.NBIF1.DEV2.F0::NBIF_FUNC_STRAP0
        Entry::rmw(0x1053a008, 0x00010000, 0x00000000), // ffd23d66 NBIO0.NBIF1::NBIF_INTR_LINE_EN
        Entry::rmw(0x10934200, 0x10000000, 0x00000000), // ffd23d74 NBIO0.NBIF2.DEV0.F1::NBIF_FUNC_STRAP0
        Entry::rmw(0x1093a008, 0x00000002, 0x00000000), // ffd23d82 NBIO0.NBIF2::NBIF_INTR_LINE_EN
        Entry::rmw(0x10234200, 0x10000000, 0x00000000), // ffd23d90 NBIO1.NBIF0.DEV0.F1::NBIF_FUNC_STRAP0
        Entry::rmw(0x1023a008, 0x00000002, 0x00000000), // ffd23d9e NBIO1.NBIF0::NBIF_INTR_LINE_EN
        Entry::rmw(0x10634800, 0x10000000, 0x00000000), // ffd23dac NBIO1.NBIF1.DEV0.F4::NBIF_FUNC_STRAP0
        Entry::rmw(0x1063a008, 0x00000010, 0x00000000), // ffd23dba NBIO1.NBIF1::NBIF_INTR_LINE_EN
        Entry::rmw(0x10634200, 0x10000000, 0x00000000), // ffd23dc8 NBIO1.NBIF1.DEV0.F1::NBIF_FUNC_STRAP0
        Entry::rmw(0x1063a008, 0x00000002, 0x00000000), // ffd23dd6 NBIO1.NBIF1::NBIF_INTR_LINE_EN
        Entry::rmw(0x1063a008, 0x00000004, 0x00000004), // ffd23de4 NBIO1.NBIF1::NBIF_INTR_LINE_EN
        Entry::rmw(0x1023a008, 0x00000004, 0x00000004), // ffd23df2 NBIO1.NBIF0::NBIF_INTR_LINE_EN
        Entry::rmw(0x10634600, 0x10000000, 0x00000000), // ffd23e00 NBIO1.NBIF1.DEV0.F3::NBIF_FUNC_STRAP0
        Entry::rmw(0x1063a008, 0x00000008, 0x00000000), // ffd23e0e NBIO1.NBIF1::NBIF_INTR_LINE_EN
        Entry::rmw(0x10635000, 0x10000000, 0x10000000), // ffd23e1c NBIO1.NBIF1.DEV1.F0::NBIF_FUNC_STRAP0
        Entry::rmw(0x1063a008, 0x00000100, 0x00000100), // ffd23e2a NBIO1.NBIF1::NBIF_INTR_LINE_EN
        Entry::rmw(0x10636000, 0x10000000, 0x10000000), // ffd23e38 NBIO1.NBIF1.DEV2.F0::NBIF_FUNC_STRAP0
        Entry::rmw(0x1063a008, 0x00010000, 0x00010000), // ffd23e46 NBIO1.NBIF1::NBIF_INTR_LINE_EN
        Entry::rmw(0x10a34200, 0x10000000, 0x00000000), // ffd23e54 NBIO1.NBIF2.DEV0.F1::NBIF_FUNC_STRAP0
        Entry::rmw(0x10a3a008, 0x00000002, 0x00000000), // ffd23e62 NBIO1.NBIF2::NBIF_INTR_LINE_EN
        Entry::rmw(0x10334200, 0x10000000, 0x00000000), // ffd23e70 NBIO2.NBIF0.DEV0.F1::NBIF_FUNC_STRAP0
        Entry::rmw(0x1033a008, 0x00000002, 0x00000000), // ffd23e7e NBIO2.NBIF0::NBIF_INTR_LINE_EN
        Entry::rmw(0x10734800, 0x10000000, 0x10000000).when(Knob::HdAudio, Cmp::Eq, 0x1), // ffd23e8c NBIO2.NBIF1.DEV0.F4::NBIF_FUNC_STRAP0 [PCD 0x1ad HD audio (NBIO3 NBIF1 F4) enable, default 0x0]
        Entry::rmw(0x1073a008, 0x00000010, 0x00000010).when(Knob::HdAudio, Cmp::Eq, 0x1), // ffd23ea3 NBIO2.NBIF1::NBIF_INTR_LINE_EN [PCD 0x1ad HD audio (NBIO3 NBIF1 F4) enable, default 0x0]
        Entry::rmw(0x10734800, 0x10000000, 0x00000000).when(Knob::HdAudio, Cmp::Eq, 0x0), // ffd23eba NBIO2.NBIF1.DEV0.F4::NBIF_FUNC_STRAP0 [PCD 0x1ad HD audio (NBIO3 NBIF1 F4) enable, default 0x0]
        Entry::rmw(0x1073a008, 0x00000010, 0x00000000).when(Knob::HdAudio, Cmp::Eq, 0x0), // ffd23ed1 NBIO2.NBIF1::NBIF_INTR_LINE_EN [PCD 0x1ad HD audio (NBIO3 NBIF1 F4) enable, default 0x0]
        Entry::rmw(0x10734200, 0x10000000, 0x10000000), // ffd23ee8 NBIO2.NBIF1.DEV0.F1::NBIF_FUNC_STRAP0
        Entry::rmw(0x1073a008, 0x00000002, 0x00000002), // ffd23ef6 NBIO2.NBIF1::NBIF_INTR_LINE_EN
        Entry::rmw(0x1073a008, 0x00000004, 0x00000004), // ffd23f04 NBIO2.NBIF1::NBIF_INTR_LINE_EN
        Entry::rmw(0x1033a008, 0x00000004, 0x00000004), // ffd23f12 NBIO2.NBIF0::NBIF_INTR_LINE_EN
        Entry::rmw(0x1073a008, 0x00000008, 0x00000008), // ffd23f20 NBIO2.NBIF1::NBIF_INTR_LINE_EN
        Entry::rmw(0x10735000, 0x10000000, 0x10000000), // ffd23f2e NBIO2.NBIF1.DEV1.F0::NBIF_FUNC_STRAP0
        Entry::rmw(0x1073a008, 0x00000100, 0x00000100), // ffd23f3c NBIO2.NBIF1::NBIF_INTR_LINE_EN
        Entry::rmw(0x10736000, 0x10000000, 0x10000000), // ffd23f4a NBIO2.NBIF1.DEV2.F0::NBIF_FUNC_STRAP0
        Entry::rmw(0x1073a008, 0x00010000, 0x00010000), // ffd23f58 NBIO2.NBIF1::NBIF_INTR_LINE_EN
        Entry::rmw(0x10b34200, 0x10000000, 0x00000000), // ffd23f66 NBIO2.NBIF2.DEV0.F1::NBIF_FUNC_STRAP0
        Entry::rmw(0x10b3a008, 0x00000002, 0x00000000), // ffd23f74 NBIO2.NBIF2::NBIF_INTR_LINE_EN
        Entry::rmw(0x10434200, 0x10000000, 0x00000000), // ffd23f82 NBIO3.NBIF0.DEV0.F1::NBIF_FUNC_STRAP0
        Entry::rmw(0x1043a008, 0x00000002, 0x00000000), // ffd23f90 NBIO3.NBIF0::NBIF_INTR_LINE_EN
        Entry::rmw(0x10834800, 0x10000000, 0x00000000), // ffd23f9e NBIO3.NBIF1.DEV0.F4::NBIF_FUNC_STRAP0
        Entry::rmw(0x1083a008, 0x00000010, 0x00000000), // ffd23fac NBIO3.NBIF1::NBIF_INTR_LINE_EN
        Entry::rmw(0x10834200, 0x10000000, 0x00000000), // ffd23fba NBIO3.NBIF1.DEV0.F1::NBIF_FUNC_STRAP0
        Entry::rmw(0x1083a008, 0x00000002, 0x00000000), // ffd23fc8 NBIO3.NBIF1::NBIF_INTR_LINE_EN
        Entry::rmw(0x1083a008, 0x00000004, 0x00000004), // ffd23fd6 NBIO3.NBIF1::NBIF_INTR_LINE_EN
        Entry::rmw(0x1043a008, 0x00000004, 0x00000004), // ffd23fe4 NBIO3.NBIF0::NBIF_INTR_LINE_EN
        Entry::rmw(0x1083a008, 0x00000008, 0x00000008), // ffd23ff2 NBIO3.NBIF1::NBIF_INTR_LINE_EN
        Entry::rmw(0x10835000, 0x10000000, 0x00000000), // ffd24000 NBIO3.NBIF1.DEV1.F0::NBIF_FUNC_STRAP0
        Entry::rmw(0x1083a008, 0x00000100, 0x00000000), // ffd2400e NBIO3.NBIF1::NBIF_INTR_LINE_EN
        Entry::rmw(0x10836000, 0x10000000, 0x00000000), // ffd2401c NBIO3.NBIF1.DEV2.F0::NBIF_FUNC_STRAP0
        Entry::rmw(0x1083a008, 0x00010000, 0x00000000), // ffd2402a NBIO3.NBIF1::NBIF_INTR_LINE_EN
        Entry::rmw(0x10c34200, 0x10000000, 0x00000000), // ffd24038 NBIO3.NBIF2.DEV0.F1::NBIF_FUNC_STRAP0
        Entry::rmw(0x10c3a008, 0x00000002, 0x00000000), // ffd24046 NBIO3.NBIF2::NBIF_INTR_LINE_EN
        Entry::rmw(0x13c31004, 0x00000004, 0x00000004), // ffd24054 IOHC1.PCIE0::IOHCDEV_PCIE_BRIDGE_CTL[0]
        Entry::rmw(0x13c31404, 0x00000004, 0x00000004), // ffd24062 IOHC1.PCIE0::IOHCDEV_PCIE_BRIDGE_CTL[1]
        Entry::rmw(0x13d31004, 0x00000004, 0x00000004), // ffd24070 IOHC2.PCIE0::IOHCDEV_PCIE_BRIDGE_CTL[0]
        Entry::rmw(0x13d31404, 0x00000004, 0x00000004), // ffd2407e IOHC2.PCIE0::IOHCDEV_PCIE_BRIDGE_CTL[1]
        Entry::rmw(0x13e31004, 0x00000004, 0x00000004), // ffd2408c IOHC3.PCIE0::IOHCDEV_PCIE_BRIDGE_CTL[0]
        Entry::rmw(0x13e31404, 0x00000004, 0x00000004), // ffd2409a IOHC3.PCIE0::IOHCDEV_PCIE_BRIDGE_CTL[1]
        Entry::rmw(0x13c31004, 0x00000001, 0x00000001), // ffd240a8 IOHC1.PCIE0::IOHCDEV_PCIE_BRIDGE_CTL[0]
        Entry::rmw(0x13c31404, 0x00000001, 0x00000001), // ffd240b6 IOHC1.PCIE0::IOHCDEV_PCIE_BRIDGE_CTL[1]
        Entry::rmw(0x13d31004, 0x00000001, 0x00000001), // ffd240c4 IOHC2.PCIE0::IOHCDEV_PCIE_BRIDGE_CTL[0]
        Entry::rmw(0x13d31404, 0x00000001, 0x00000001), // ffd240d2 IOHC2.PCIE0::IOHCDEV_PCIE_BRIDGE_CTL[1]
        Entry::rmw(0x13e31004, 0x00000001, 0x00000001), // ffd240e0 IOHC3.PCIE0::IOHCDEV_PCIE_BRIDGE_CTL[0]
        Entry::rmw(0x13e31404, 0x00000001, 0x00000001), // ffd240ee IOHC3.PCIE0::IOHCDEV_PCIE_BRIDGE_CTL[1]
        Entry::rmw(0x04400000, 0xffc00000, 0x00000000).when(Knob::IohcClockGating, Cmp::Eq, 0x1), // ffd240fc SDPMUX0::SDPMUX_GCG_LCLK_CTL0 [PCD 0xa0 IOHC/IOAGR/SDPMUX/IOAPIC clock gating, default 0x1]
        Entry::rmw(0x04400000, 0xffc00000, 0xffc00000).when(Knob::IohcClockGating, Cmp::Eq, 0x0), // ffd24113 SDPMUX0::SDPMUX_GCG_LCLK_CTL0 [PCD 0xa0 IOHC/IOAGR/SDPMUX/IOAPIC clock gating, default 0x1]
        Entry::rmw(0x04400004, 0xffc00000, 0x00000000).when(Knob::IohcClockGating, Cmp::Eq, 0x1), // ffd2412a SDPMUX0::SDPMUX_GCG_LCLK_CTL1 [PCD 0xa0 IOHC/IOAGR/SDPMUX/IOAPIC clock gating, default 0x1]
        Entry::rmw(0x04400004, 0xffc00000, 0xffc00000).when(Knob::IohcClockGating, Cmp::Eq, 0x0), // ffd24141 SDPMUX0::SDPMUX_GCG_LCLK_CTL1 [PCD 0xa0 IOHC/IOAGR/SDPMUX/IOAPIC clock gating, default 0x1]
        Entry::rmw(0x04e00000, 0xffc00000, 0x00000000).when(Knob::IohcClockGating, Cmp::Eq, 0x1), // ffd24158 SDPMUX1::SDPMUX_GCG_LCLK_CTL0 [PCD 0xa0 IOHC/IOAGR/SDPMUX/IOAPIC clock gating, default 0x1]
        Entry::rmw(0x04e00004, 0xffc00000, 0x00000000).when(Knob::IohcClockGating, Cmp::Eq, 0x1), // ffd2416f SDPMUX1::SDPMUX_GCG_LCLK_CTL1 [PCD 0xa0 IOHC/IOAGR/SDPMUX/IOAPIC clock gating, default 0x1]
        Entry::rmw(0x04e00004, 0xffc00000, 0xffc00000).when(Knob::IohcClockGating, Cmp::Eq, 0x0), // ffd24186 SDPMUX1::SDPMUX_GCG_LCLK_CTL1 [PCD 0xa0 IOHC/IOAGR/SDPMUX/IOAPIC clock gating, default 0x1]
        Entry::rmw(0x04f00000, 0xffc00000, 0x00000000).when(Knob::IohcClockGating, Cmp::Eq, 0x1), // ffd2419d SDPMUX2::SDPMUX_GCG_LCLK_CTL0 [PCD 0xa0 IOHC/IOAGR/SDPMUX/IOAPIC clock gating, default 0x1]
        Entry::rmw(0x04f00000, 0xffc00000, 0xffc00000).when(Knob::IohcClockGating, Cmp::Eq, 0x0), // ffd241b4 SDPMUX2::SDPMUX_GCG_LCLK_CTL0 [PCD 0xa0 IOHC/IOAGR/SDPMUX/IOAPIC clock gating, default 0x1]
        Entry::rmw(0x04f00004, 0xffc00000, 0x00000000).when(Knob::IohcClockGating, Cmp::Eq, 0x1), // ffd241cb SDPMUX2::SDPMUX_GCG_LCLK_CTL1 [PCD 0xa0 IOHC/IOAGR/SDPMUX/IOAPIC clock gating, default 0x1]
        Entry::rmw(0x04f00004, 0xffc00000, 0xffc00000).when(Knob::IohcClockGating, Cmp::Eq, 0x0), // ffd241e2 SDPMUX2::SDPMUX_GCG_LCLK_CTL1 [PCD 0xa0 IOHC/IOAGR/SDPMUX/IOAPIC clock gating, default 0x1]
        Entry::rmw(0x05000000, 0xffc00000, 0x00000000).when(Knob::IohcClockGating, Cmp::Eq, 0x1), // ffd241f9 SDPMUX3::SDPMUX_GCG_LCLK_CTL0 [PCD 0xa0 IOHC/IOAGR/SDPMUX/IOAPIC clock gating, default 0x1]
        Entry::rmw(0x05000000, 0xffc00000, 0xffc00000).when(Knob::IohcClockGating, Cmp::Eq, 0x0), // ffd24210 SDPMUX3::SDPMUX_GCG_LCLK_CTL0 [PCD 0xa0 IOHC/IOAGR/SDPMUX/IOAPIC clock gating, default 0x1]
        Entry::rmw(0x05000004, 0xffc00000, 0x00000000).when(Knob::IohcClockGating, Cmp::Eq, 0x1), // ffd24227 SDPMUX3::SDPMUX_GCG_LCLK_CTL1 [PCD 0xa0 IOHC/IOAGR/SDPMUX/IOAPIC clock gating, default 0x1]
        Entry::rmw(0x05000004, 0xffc00000, 0xffc00000).when(Knob::IohcClockGating, Cmp::Eq, 0x0), // ffd2423e SDPMUX3::SDPMUX_GCG_LCLK_CTL1 [PCD 0xa0 IOHC/IOAGR/SDPMUX/IOAPIC clock gating, default 0x1]
        Entry::rmw(0x17400004, 0x00010001, 0x00010001).when(Knob::SstClockGating, Cmp::Eq, 0x1), // ffd24255 SST(NBIO3.SST1)::SST_CLOCK_CTL[0] [PCD 0x8e SST clock gating, default 0x1]
        Entry::rmw(0x17400004, 0x00010001, 0x00000000).when(Knob::SstClockGating, Cmp::Eq, 0x0), // ffd2426c SST(NBIO3.SST1)::SST_CLOCK_CTL[0] [PCD 0x8e SST clock gating, default 0x1]
        Entry::rmw(0x17400004, 0x0000ff00, 0x0000f000).when(Knob::SstClockGating, Cmp::Eq, 0x1), // ffd24283 SST(NBIO3.SST1)::SST_CLOCK_CTL[0] [PCD 0x8e SST clock gating, default 0x1]
        Entry::rmw(0x17400404, 0x00000010, 0x00000010).when(Knob::SstClockGating, Cmp::Eq, 0x1), // ffd2429a SST(NBIO3.SST1)::SST_SION_WRAP_CFG_GCG_LCLK_CTL[0] [PCD 0x8e SST clock gating, default 0x1]
        Entry::rmw(0x17400404, 0x00000010, 0x00000000).when(Knob::SstClockGating, Cmp::Eq, 0x0), // ffd242b1 SST(NBIO3.SST1)::SST_SION_WRAP_CFG_GCG_LCLK_CTL[0] [PCD 0x8e SST clock gating, default 0x1]
        Entry::rmw(0x1013a21c, 0x00000001, 0x00000001).when(Knob::NbifClockGating, Cmp::Eq, 0x1), // ffd242c8 NBIO0.NBIF0::NBIF_MGCG_CTL_LCLK [PCD 0x85 NBIF clock gating (0x3a21c bit0), default 0x1]
        Entry::rmw(0x1053a21c, 0x00000001, 0x00000001).when(Knob::NbifClockGating, Cmp::Eq, 0x1), // ffd242df NBIO0.NBIF1::NBIF_MGCG_CTL_LCLK [PCD 0x85 NBIF clock gating (0x3a21c bit0), default 0x1]
        Entry::rmw(0x1093a21c, 0x00000001, 0x00000001).when(Knob::NbifClockGating, Cmp::Eq, 0x1), // ffd242f6 NBIO0.NBIF2::NBIF_MGCG_CTL_LCLK [PCD 0x85 NBIF clock gating (0x3a21c bit0), default 0x1]
        Entry::rmw(0x1023a21c, 0x00000001, 0x00000001).when(Knob::NbifClockGating, Cmp::Eq, 0x1), // ffd2430d NBIO1.NBIF0::NBIF_MGCG_CTL_LCLK [PCD 0x85 NBIF clock gating (0x3a21c bit0), default 0x1]
        Entry::rmw(0x1063a21c, 0x00000001, 0x00000001).when(Knob::NbifClockGating, Cmp::Eq, 0x1), // ffd24324 NBIO1.NBIF1::NBIF_MGCG_CTL_LCLK [PCD 0x85 NBIF clock gating (0x3a21c bit0), default 0x1]
        Entry::rmw(0x10a3a21c, 0x00000001, 0x00000001).when(Knob::NbifClockGating, Cmp::Eq, 0x1), // ffd2433b NBIO1.NBIF2::NBIF_MGCG_CTL_LCLK [PCD 0x85 NBIF clock gating (0x3a21c bit0), default 0x1]
        Entry::rmw(0x1033a21c, 0x00000001, 0x00000001).when(Knob::NbifClockGating, Cmp::Eq, 0x1), // ffd24352 NBIO2.NBIF0::NBIF_MGCG_CTL_LCLK [PCD 0x85 NBIF clock gating (0x3a21c bit0), default 0x1]
        Entry::rmw(0x1073a21c, 0x00000001, 0x00000001).when(Knob::NbifClockGating, Cmp::Eq, 0x1), // ffd24369 NBIO2.NBIF1::NBIF_MGCG_CTL_LCLK [PCD 0x85 NBIF clock gating (0x3a21c bit0), default 0x1]
        Entry::rmw(0x10b3a21c, 0x00000001, 0x00000001).when(Knob::NbifClockGating, Cmp::Eq, 0x1), // ffd24380 NBIO2.NBIF2::NBIF_MGCG_CTL_LCLK [PCD 0x85 NBIF clock gating (0x3a21c bit0), default 0x1]
        Entry::rmw(0x1043a21c, 0x00000001, 0x00000001).when(Knob::NbifClockGating, Cmp::Eq, 0x1), // ffd24397 NBIO3.NBIF0::NBIF_MGCG_CTL_LCLK [PCD 0x85 NBIF clock gating (0x3a21c bit0), default 0x1]
        Entry::rmw(0x1083a21c, 0x00000001, 0x00000001).when(Knob::NbifClockGating, Cmp::Eq, 0x1), // ffd243ae NBIO3.NBIF1::NBIF_MGCG_CTL_LCLK [PCD 0x85 NBIF clock gating (0x3a21c bit0), default 0x1]
        Entry::rmw(0x10c3a21c, 0x00000001, 0x00000001).when(Knob::NbifClockGating, Cmp::Eq, 0x1), // ffd243c5 NBIO3.NBIF2::NBIF_MGCG_CTL_LCLK [PCD 0x85 NBIF clock gating (0x3a21c bit0), default 0x1]
        Entry::rmw(0x01811008, 0x00010000, 0x00010000), // ffd243dc NBIO0.NBIF1.ALT::NBIF_ALT_BGEN_BYP_SHUB
        Entry::rmw(0x01911008, 0x00010000, 0x00010000), // ffd243ea NBIO1.NBIF1.ALT::NBIF_ALT_BGEN_BYP_SHUB
        Entry::rmw(0x1013a010, 0x10000000, 0x10000000), // ffd243f8 NBIO0.NBIF0::NBIF_BIFC_MISC_CTL0
        Entry::rmw(0x1053a010, 0x10000000, 0x10000000), // ffd24406 NBIO0.NBIF1::NBIF_BIFC_MISC_CTL0
        Entry::rmw(0x1093a010, 0x10000000, 0x10000000), // ffd24414 NBIO0.NBIF2::NBIF_BIFC_MISC_CTL0
        Entry::rmw(0x1023a010, 0x10000000, 0x10000000), // ffd24422 NBIO1.NBIF0::NBIF_BIFC_MISC_CTL0
        Entry::rmw(0x1063a010, 0x10000000, 0x10000000), // ffd24430 NBIO1.NBIF1::NBIF_BIFC_MISC_CTL0
        Entry::rmw(0x10a3a010, 0x10000000, 0x10000000), // ffd2443e NBIO1.NBIF2::NBIF_BIFC_MISC_CTL0
        Entry::rmw(0x1033a010, 0x10000000, 0x10000000), // ffd2444c NBIO2.NBIF0::NBIF_BIFC_MISC_CTL0
        Entry::rmw(0x1073a010, 0x10000000, 0x10000000), // ffd2445a NBIO2.NBIF1::NBIF_BIFC_MISC_CTL0
        Entry::rmw(0x10b3a010, 0x10000000, 0x10000000), // ffd24468 NBIO2.NBIF2::NBIF_BIFC_MISC_CTL0
        Entry::rmw(0x1043a010, 0x10000000, 0x10000000), // ffd24476 NBIO3.NBIF0::NBIF_BIFC_MISC_CTL0
        Entry::rmw(0x1083a010, 0x10000000, 0x10000000), // ffd24484 NBIO3.NBIF1::NBIF_BIFC_MISC_CTL0
        Entry::rmw(0x10c3a010, 0x10000000, 0x10000000), // ffd24492 NBIO3.NBIF2::NBIF_BIFC_MISC_CTL0
    ];

    /// `gn.nbio`: 302 records. Every NBIO quadrant.
    ///
    /// milan-s8030-v404 AmdNbioBaseGnPei 0ca995f8-17d4-4402-bd37-ee4da6229751, PE sha256 fb16429423b69dd6…,
    /// table VA 0xffd22a20, observed bytes.
    pub static NBIO: &[Entry] = &[
        Entry::rmw(0x13b10118, 0x00000006, 0x00000002).when(Knob::IohcP2p, Cmp::Eq, 0x1), // ffd22a20 IOHC0::IOHC_FCTL [PCD 0x194 IOHC_FCTL P2P mode (1/2), default 0x1]
        Entry::rmw(0x13b10118, 0x00000006, 0x00000004).when(Knob::IohcP2p, Cmp::Eq, 0x2), // ffd22a37 IOHC0::IOHC_FCTL [PCD 0x194 IOHC_FCTL P2P mode (1/2), default 0x1]
        Entry::rmw(0x13b10230, 0x00000003, 0x00000001), // ffd22a4e
        Entry::rmw(0x13b10028, 0x0fffffff, 0x02620006), // ffd22a5c IOHC0::IOHC_PCIE_CRS_COUNT
        Entry::rmw(0x13b15c9c, 0x000000ff, 0x00000011), // ffd22a6a IOHC0::IOHC_SION_LLWD_THRESH
        Entry::write(0x13b14400, 0x08080808), // ffd22a78 IOHC0::IOHC_SION_S0_CLIREQ_BURST_LOW[0]
        Entry::write(0x13b14804, 0x08080808), // ffd22a82 IOHC0::IOHC_SION_S0_CLIREQ_BURST_LOW[1]
        Entry::write(0x13b14c08, 0x08080808), // ffd22a8c IOHC0::IOHC_SION_S0_CLIREQ_BURST_LOW[2]
        Entry::write(0x13b1500c, 0x08080808), // ffd22a96 IOHC0::IOHC_SION_S0_CLIREQ_BURST_LOW[3]
        Entry::write(0x13b15410, 0x08080808), // ffd22aa0 IOHC0::IOHC_SION_S0_CLIREQ_BURST_LOW[4]
        Entry::write(0x13b15814, 0x08080808), // ffd22aaa IOHC0::IOHC_SION_S0_CLIREQ_BURST_LOW[5]
        Entry::write(0x13b15c18, 0x08080808), // ffd22ab4 IOHC0::IOHC_SION_S0_CLIREQ_BURST_LOW[6]
        Entry::write(0x13b14404, 0x08080808), // ffd22abe IOHC0::IOHC_SION_S0_CLIREQ_BURST_HI[0]
        Entry::write(0x13b14808, 0x08080808), // ffd22ac8 IOHC0::IOHC_SION_S0_CLIREQ_BURST_HI[1]
        Entry::write(0x13b14c0c, 0x08080808), // ffd22ad2 IOHC0::IOHC_SION_S0_CLIREQ_BURST_HI[2]
        Entry::write(0x13b15010, 0x08080808), // ffd22adc IOHC0::IOHC_SION_S0_CLIREQ_BURST_HI[3]
        Entry::write(0x13b15414, 0x08080808), // ffd22ae6 IOHC0::IOHC_SION_S0_CLIREQ_BURST_HI[4]
        Entry::write(0x13b15818, 0x08080808), // ffd22af0 IOHC0::IOHC_SION_S0_CLIREQ_BURST_HI[5]
        Entry::write(0x13b15c1c, 0x08080808), // ffd22afa IOHC0::IOHC_SION_S0_CLIREQ_BURST_HI[6]
        Entry::write(0x13b14408, 0x21212121), // ffd22b04 IOHC0::IOHC_SION_S0_CLIREQ_TIME_LOW[0]
        Entry::write(0x13b1480c, 0x21212121), // ffd22b0e IOHC0::IOHC_SION_S0_CLIREQ_TIME_LOW[1]
        Entry::write(0x13b14c10, 0x21212121), // ffd22b18 IOHC0::IOHC_SION_S0_CLIREQ_TIME_LOW[2]
        Entry::write(0x13b1440c, 0x21212121), // ffd22b22 IOHC0::IOHC_SION_S0_CLIREQ_TIME_HI[0]
        Entry::write(0x13b14810, 0x21212121), // ffd22b2c IOHC0::IOHC_SION_S0_CLIREQ_TIME_HI[1]
        Entry::write(0x13b14c14, 0x21212121), // ffd22b36 IOHC0::IOHC_SION_S0_CLIREQ_TIME_HI[2]
        Entry::write(0x13b15014, 0x84218421), // ffd22b40 IOHC0::IOHC_SION_S0_CLIREQ_TIME_LOW[3]
        Entry::write(0x13b15418, 0x84218421), // ffd22b4a IOHC0::IOHC_SION_S0_CLIREQ_TIME_LOW[4]
        Entry::write(0x13b15018, 0x84218421), // ffd22b54 IOHC0::IOHC_SION_S0_CLIREQ_TIME_HI[3]
        Entry::write(0x13b1541c, 0x84218421), // ffd22b5e IOHC0::IOHC_SION_S0_CLIREQ_TIME_HI[4]
        Entry::write(0x13b1581c, 0x85218521), // ffd22b68 IOHC0::IOHC_SION_S0_CLIREQ_TIME_LOW[5]
        Entry::write(0x13b15820, 0x85218521), // ffd22b72 IOHC0::IOHC_SION_S0_CLIREQ_TIME_HI[5]
        Entry::write(0x13b14430, 0x08080808), // ffd22b7c IOHC0::IOHC_SION_S1_CLIREQ_BURST_LOW[0]
        Entry::write(0x13b14834, 0x08080808), // ffd22b86 IOHC0::IOHC_SION_S1_CLIREQ_BURST_LOW[1]
        Entry::write(0x13b14c38, 0x08080808), // ffd22b90 IOHC0::IOHC_SION_S1_CLIREQ_BURST_LOW[2]
        Entry::write(0x13b1503c, 0x08080808), // ffd22b9a IOHC0::IOHC_SION_S1_CLIREQ_BURST_LOW[3]
        Entry::write(0x13b15440, 0x08080808), // ffd22ba4 IOHC0::IOHC_SION_S1_CLIREQ_BURST_LOW[4]
        Entry::write(0x13b15844, 0x08080808), // ffd22bae IOHC0::IOHC_SION_S1_CLIREQ_BURST_LOW[5]
        Entry::write(0x13b15c48, 0x08080808), // ffd22bb8 IOHC0::IOHC_SION_S1_CLIREQ_BURST_LOW[6]
        Entry::write(0x13b14434, 0x08080808), // ffd22bc2 IOHC0::IOHC_SION_S1_CLIREQ_BURST_HI[0]
        Entry::write(0x13b14838, 0x08080808), // ffd22bcc IOHC0::IOHC_SION_S1_CLIREQ_BURST_HI[1]
        Entry::write(0x13b14c3c, 0x08080808), // ffd22bd6 IOHC0::IOHC_SION_S1_CLIREQ_BURST_HI[2]
        Entry::write(0x13b15040, 0x08080808), // ffd22be0 IOHC0::IOHC_SION_S1_CLIREQ_BURST_HI[3]
        Entry::write(0x13b15444, 0x08080808), // ffd22bea IOHC0::IOHC_SION_S1_CLIREQ_BURST_HI[4]
        Entry::write(0x13b15848, 0x08080808), // ffd22bf4 IOHC0::IOHC_SION_S1_CLIREQ_BURST_HI[5]
        Entry::write(0x13b15c4c, 0x08080808), // ffd22bfe IOHC0::IOHC_SION_S1_CLIREQ_BURST_HI[6]
        Entry::write(0x13b14410, 0x02020202), // ffd22c08 IOHC0::IOHC_SION_S0_RDRSP_BURST_LOW[0]
        Entry::write(0x13b14814, 0x02020202), // ffd22c12 IOHC0::IOHC_SION_S0_RDRSP_BURST_LOW[1]
        Entry::write(0x13b14c18, 0x02020202), // ffd22c1c IOHC0::IOHC_SION_S0_RDRSP_BURST_LOW[2]
        Entry::write(0x13b1501c, 0x02020202), // ffd22c26 IOHC0::IOHC_SION_S0_RDRSP_BURST_LOW[3]
        Entry::write(0x13b15420, 0x02020202), // ffd22c30 IOHC0::IOHC_SION_S0_RDRSP_BURST_LOW[4]
        Entry::write(0x13b15824, 0x02020202), // ffd22c3a IOHC0::IOHC_SION_S0_RDRSP_BURST_LOW[5]
        Entry::write(0x13b15c28, 0x02020202), // ffd22c44 IOHC0::IOHC_SION_S0_RDRSP_BURST_LOW[6]
        Entry::write(0x13b14414, 0x02020202), // ffd22c4e IOHC0::IOHC_SION_S0_RDRSP_BURST_HI[0]
        Entry::write(0x13b14818, 0x02020202), // ffd22c58 IOHC0::IOHC_SION_S0_RDRSP_BURST_HI[1]
        Entry::write(0x13b14c1c, 0x02020202), // ffd22c62 IOHC0::IOHC_SION_S0_RDRSP_BURST_HI[2]
        Entry::write(0x13b15020, 0x02020202), // ffd22c6c IOHC0::IOHC_SION_S0_RDRSP_BURST_HI[3]
        Entry::write(0x13b15424, 0x02020202), // ffd22c76 IOHC0::IOHC_SION_S0_RDRSP_BURST_HI[4]
        Entry::write(0x13b15828, 0x02020202), // ffd22c80 IOHC0::IOHC_SION_S0_RDRSP_BURST_HI[5]
        Entry::write(0x13b15c2c, 0x02020202), // ffd22c8a IOHC0::IOHC_SION_S0_RDRSP_BURST_HI[6]
        Entry::write(0x13b14440, 0x02020202), // ffd22c94 IOHC0::IOHC_SION_S1_RDRSP_BURST_LOW[0]
        Entry::write(0x13b14844, 0x02020202), // ffd22c9e IOHC0::IOHC_SION_S1_RDRSP_BURST_LOW[1]
        Entry::write(0x13b14c48, 0x02020202), // ffd22ca8 IOHC0::IOHC_SION_S1_RDRSP_BURST_LOW[2]
        Entry::write(0x13b1504c, 0x02020202), // ffd22cb2 IOHC0::IOHC_SION_S1_RDRSP_BURST_LOW[3]
        Entry::write(0x13b15450, 0x02020202), // ffd22cbc IOHC0::IOHC_SION_S1_RDRSP_BURST_LOW[4]
        Entry::write(0x13b15854, 0x02020202), // ffd22cc6 IOHC0::IOHC_SION_S1_RDRSP_BURST_LOW[5]
        Entry::write(0x13b15c58, 0x02020202), // ffd22cd0 IOHC0::IOHC_SION_S1_RDRSP_BURST_LOW[6]
        Entry::write(0x13b14444, 0x02020202), // ffd22cda IOHC0::IOHC_SION_S1_RDRSP_BURST_HI[0]
        Entry::write(0x13b14848, 0x02020202), // ffd22ce4 IOHC0::IOHC_SION_S1_RDRSP_BURST_HI[1]
        Entry::write(0x13b14c4c, 0x02020202), // ffd22cee IOHC0::IOHC_SION_S1_RDRSP_BURST_HI[2]
        Entry::write(0x13b15050, 0x02020202), // ffd22cf8 IOHC0::IOHC_SION_S1_RDRSP_BURST_HI[3]
        Entry::write(0x13b15454, 0x02020202), // ffd22d02 IOHC0::IOHC_SION_S1_RDRSP_BURST_HI[4]
        Entry::write(0x13b15858, 0x02020202), // ffd22d0c IOHC0::IOHC_SION_S1_RDRSP_BURST_HI[5]
        Entry::write(0x13b15c5c, 0x02020202), // ffd22d16 IOHC0::IOHC_SION_S1_RDRSP_BURST_HI[6]
        Entry::write(0x15b00400, 0x08080808), // ffd22d20 IOAGR0::IOAGR_SION_S0_CLIREQ_BURST_LOW[0]
        Entry::write(0x15b00800, 0x08080808), // ffd22d2a IOAGR0::IOAGR_SION_S0_CLIREQ_BURST_LOW[1]
        Entry::write(0x15b00c00, 0x08080808), // ffd22d34 IOAGR0::IOAGR_SION_S0_CLIREQ_BURST_LOW[2]
        Entry::write(0x15b01000, 0x08080808), // ffd22d3e IOAGR0::IOAGR_SION_S0_CLIREQ_BURST_LOW[3]
        Entry::write(0x15b00404, 0x08080808), // ffd22d48 IOAGR0::IOAGR_SION_S0_CLIREQ_BURST_HI[0]
        Entry::write(0x15b00804, 0x08080808), // ffd22d52 IOAGR0::IOAGR_SION_S0_CLIREQ_BURST_HI[1]
        Entry::write(0x15b00c04, 0x08080808), // ffd22d5c IOAGR0::IOAGR_SION_S0_CLIREQ_BURST_HI[2]
        Entry::write(0x15b01004, 0x08080808), // ffd22d66 IOAGR0::IOAGR_SION_S0_CLIREQ_BURST_HI[3]
        Entry::write(0x15b00408, 0x21212121), // ffd22d70 IOAGR0::IOAGR_SION_S0_CLIREQ_TIME_LOW[0]
        Entry::write(0x15b00808, 0x21212121), // ffd22d7a IOAGR0::IOAGR_SION_S0_CLIREQ_TIME_LOW[1]
        Entry::write(0x15b00c08, 0x21212121), // ffd22d84 IOAGR0::IOAGR_SION_S0_CLIREQ_TIME_LOW[2]
        Entry::write(0x15b0040c, 0x21212121), // ffd22d8e IOAGR0::IOAGR_SION_S0_CLIREQ_TIME_HI[0]
        Entry::write(0x15b0080c, 0x21212121), // ffd22d98 IOAGR0::IOAGR_SION_S0_CLIREQ_TIME_HI[1]
        Entry::write(0x15b00c0c, 0x21212121), // ffd22da2 IOAGR0::IOAGR_SION_S0_CLIREQ_TIME_HI[2]
        Entry::write(0x15b01008, 0x84218421), // ffd22dac IOAGR0::IOAGR_SION_S0_CLIREQ_TIME_LOW[3]
        Entry::write(0x15b0100c, 0x84218421), // ffd22db6 IOAGR0::IOAGR_SION_S0_CLIREQ_TIME_HI[3]
        Entry::write(0x15b00430, 0x08080808), // ffd22dc0 IOAGR0::IOAGR_SION_S1_CLIREQ_BURST_LOW[0]
        Entry::write(0x15b00830, 0x08080808), // ffd22dca IOAGR0::IOAGR_SION_S1_CLIREQ_BURST_LOW[1]
        Entry::write(0x15b00c30, 0x08080808), // ffd22dd4 IOAGR0::IOAGR_SION_S1_CLIREQ_BURST_LOW[2]
        Entry::write(0x15b01030, 0x08080808), // ffd22dde IOAGR0::IOAGR_SION_S1_CLIREQ_BURST_LOW[3]
        Entry::write(0x15b00434, 0x08080808), // ffd22de8 IOAGR0::IOAGR_SION_S1_CLIREQ_BURST_HI[0]
        Entry::write(0x15b00834, 0x08080808), // ffd22df2 IOAGR0::IOAGR_SION_S1_CLIREQ_BURST_HI[1]
        Entry::write(0x15b00c34, 0x08080808), // ffd22dfc IOAGR0::IOAGR_SION_S1_CLIREQ_BURST_HI[2]
        Entry::write(0x15b01034, 0x08080808), // ffd22e06 IOAGR0::IOAGR_SION_S1_CLIREQ_BURST_HI[3]
        Entry::write(0x15b00410, 0x02020202), // ffd22e10 IOAGR0::IOAGR_SION_S0_RDRSP_BURST_LOW[0]
        Entry::write(0x15b00810, 0x02020202), // ffd22e1a IOAGR0::IOAGR_SION_S0_RDRSP_BURST_LOW[1]
        Entry::write(0x15b00c10, 0x02020202), // ffd22e24 IOAGR0::IOAGR_SION_S0_RDRSP_BURST_LOW[2]
        Entry::write(0x15b01010, 0x02020202), // ffd22e2e IOAGR0::IOAGR_SION_S0_RDRSP_BURST_LOW[3]
        Entry::write(0x15b00414, 0x02020202), // ffd22e38 IOAGR0::IOAGR_SION_S0_RDRSP_BURST_HI[0]
        Entry::write(0x15b00814, 0x02020202), // ffd22e42 IOAGR0::IOAGR_SION_S0_RDRSP_BURST_HI[1]
        Entry::write(0x15b00c14, 0x02020202), // ffd22e4c IOAGR0::IOAGR_SION_S0_RDRSP_BURST_HI[2]
        Entry::write(0x15b01014, 0x02020202), // ffd22e56 IOAGR0::IOAGR_SION_S0_RDRSP_BURST_HI[3]
        Entry::write(0x15b00440, 0x02020202), // ffd22e60 IOAGR0::IOAGR_SION_S1_RDRSP_BURST_LOW[0]
        Entry::write(0x15b00840, 0x02020202), // ffd22e6a IOAGR0::IOAGR_SION_S1_RDRSP_BURST_LOW[1]
        Entry::write(0x15b00c40, 0x02020202), // ffd22e74 IOAGR0::IOAGR_SION_S1_RDRSP_BURST_LOW[2]
        Entry::write(0x15b01040, 0x02020202), // ffd22e7e IOAGR0::IOAGR_SION_S1_RDRSP_BURST_LOW[3]
        Entry::write(0x15b00444, 0x02020202), // ffd22e88 IOAGR0::IOAGR_SION_S1_RDRSP_BURST_HI[0]
        Entry::write(0x15b00844, 0x02020202), // ffd22e92 IOAGR0::IOAGR_SION_S1_RDRSP_BURST_HI[1]
        Entry::write(0x15b00c44, 0x02020202), // ffd22e9c IOAGR0::IOAGR_SION_S1_RDRSP_BURST_HI[2]
        Entry::write(0x15b01044, 0x02020202), // ffd22ea6 IOAGR0::IOAGR_SION_S1_RDRSP_BURST_HI[3]
        Entry::rmw(0x15b01498, 0x000000ff, 0x00000011), // ffd22eb0 IOAGR0::IOAGR_SION_LLWD_THRESH
        Entry::rmw(0x13b14044, 0x1f7f1f7f, 0x1030102f), // ffd22ebe IOHC0::IOHC_USB_QOS_CTL
        Entry::rmw(0x14300040, 0x001f0037, 0x00100000), // ffd22ecc IOAPIC0::IOAPIC_ROUTE[0]
        Entry::rmw(0x14300044, 0x001f0037, 0x00110001), // ffd22eda IOAPIC0::IOAPIC_ROUTE[1]
        Entry::rmw(0x14300048, 0x001f0037, 0x00120002), // ffd22ee8 IOAPIC0::IOAPIC_ROUTE[2]
        Entry::rmw(0x1430004c, 0x001f0037, 0x00130003), // ffd22ef6 IOAPIC0::IOAPIC_ROUTE[3]
        Entry::rmw(0x14300050, 0x001f0037, 0x00100004), // ffd22f04 IOAPIC0::IOAPIC_ROUTE[4]
        Entry::rmw(0x14300054, 0x001f0037, 0x00110005), // ffd22f12 IOAPIC0::IOAPIC_ROUTE[5]
        Entry::rmw(0x14300058, 0x001f0037, 0x00120006), // ffd22f20 IOAPIC0::IOAPIC_ROUTE[6]
        Entry::rmw(0x1430005c, 0x001f0037, 0x00130007), // ffd22f2e IOAPIC0::IOAPIC_ROUTE[7]
        Entry::rmw(0x14300060, 0x001f0037, 0x000c0027), // ffd22f3c IOAPIC0::IOAPIC_ROUTE[8]
        Entry::rmw(0x14300064, 0x001f0037, 0x000d0026), // ffd22f4a IOAPIC0::IOAPIC_ROUTE[9]
        Entry::rmw(0x14300068, 0x001f0037, 0x000e0025), // ffd22f58 IOAPIC0::IOAPIC_ROUTE[10]
        Entry::rmw(0x1430006c, 0x001f0037, 0x000f0024), // ffd22f66 IOAPIC0::IOAPIC_ROUTE[11]
        Entry::rmw(0x14300070, 0x001f0037, 0x000c0023), // ffd22f74 IOAPIC0::IOAPIC_ROUTE[12]
        Entry::rmw(0x14300074, 0x001f0037, 0x000d0022), // ffd22f82 IOAPIC0::IOAPIC_ROUTE[13]
        Entry::rmw(0x14300078, 0x001f0037, 0x000e0021), // ffd22f90 IOAPIC0::IOAPIC_ROUTE[14]
        Entry::rmw(0x1430007c, 0x001f0037, 0x000f0020), // ffd22f9e IOAPIC0::IOAPIC_ROUTE[15]
        Entry::rmw(0x14300080, 0x001f0037, 0x00080030), // ffd22fac IOAPIC0::IOAPIC_ROUTE[16]
        Entry::rmw(0x14300084, 0x001f0037, 0x00090031), // ffd22fba IOAPIC0::IOAPIC_ROUTE[17]
        Entry::rmw(0x14300088, 0x001f0037, 0x000a0032), // ffd22fc8 IOAPIC0::IOAPIC_ROUTE[18]
        Entry::rmw(0x1430008c, 0x001f0037, 0x000b0033), // ffd22fd6 IOAPIC0::IOAPIC_ROUTE[19]
        Entry::rmw(0x14300090, 0x001f0037, 0x00080034), // ffd22fe4 IOAPIC0::IOAPIC_ROUTE[20]
        Entry::rmw(0x14300094, 0x001f0037, 0x00090035), // ffd22ff2 IOAPIC0::IOAPIC_ROUTE[21]
        Entry::rmw(0x13b10020, 0x00000003, 0x00000001), // ffd23000 IOHC0::IOHC_REFCLK_MODE
        Entry::rmw(0x13b10348, 0xffff0001, 0xffff0001), // ffd2300e IOHC0::IOHC_SDP_EARLY_WAKE_UP
        Entry::rmw(0x13b10344, 0x000000ff, 0x000000ff), // ffd2301c IOHC0::IOHC_SDP_PORT_CTL
        Entry::rmw(0x15b00090, 0x00000001, 0x00000001), // ffd2302a IOAGR0::IOAGR_EARLY_WAKE_UP
        Entry::rmw(0x13b00050, 0xffff0000, 0x14800000), // ffd23038
        Entry::rmw(0x13b10088, 0xffc00000, 0x00000000).when(Knob::IohcClockGating, Cmp::Eq, 0x1), // ffd23046 IOHC0::IOHC_GCG_LCLK_CTL0 [PCD 0xa0 IOHC/IOAGR/SDPMUX/IOAPIC clock gating, default 0x1]
        Entry::rmw(0x13b10088, 0xffc00000, 0xffc00000).when(Knob::IohcClockGating, Cmp::Eq, 0x0), // ffd2305d IOHC0::IOHC_GCG_LCLK_CTL0 [PCD 0xa0 IOHC/IOAGR/SDPMUX/IOAPIC clock gating, default 0x1]
        Entry::rmw(0x13b1008c, 0xffc00000, 0x00000000).when(Knob::IohcClockGating, Cmp::Eq, 0x1), // ffd23074 IOHC0::IOHC_GCG_LCLK_CTL1 [PCD 0xa0 IOHC/IOAGR/SDPMUX/IOAPIC clock gating, default 0x1]
        Entry::rmw(0x13b1008c, 0xffc00000, 0xffc00000).when(Knob::IohcClockGating, Cmp::Eq, 0x0), // ffd2308b IOHC0::IOHC_GCG_LCLK_CTL1 [PCD 0xa0 IOHC/IOAGR/SDPMUX/IOAPIC clock gating, default 0x1]
        Entry::rmw(0x13b10090, 0xffc00000, 0x00000000).when(Knob::IohcClockGating, Cmp::Eq, 0x1), // ffd230a2 IOHC0::IOHC_GCG_LCLK_CTL2 [PCD 0xa0 IOHC/IOAGR/SDPMUX/IOAPIC clock gating, default 0x1]
        Entry::rmw(0x13b10090, 0xffc00000, 0xffc00000).when(Knob::IohcClockGating, Cmp::Eq, 0x0), // ffd230b9 IOHC0::IOHC_GCG_LCLK_CTL2 [PCD 0xa0 IOHC/IOAGR/SDPMUX/IOAPIC clock gating, default 0x1]
        Entry::rmw(0x15b00000, 0xffc00000, 0x00000000).when(Knob::IohcClockGating, Cmp::Eq, 0x1), // ffd230d0 IOAGR0::IOAGR_GCG_LCLK_CTL0 [PCD 0xa0 IOHC/IOAGR/SDPMUX/IOAPIC clock gating, default 0x1]
        Entry::rmw(0x15b00000, 0xffc00000, 0xffc00000).when(Knob::IohcClockGating, Cmp::Eq, 0x0), // ffd230e7 IOAGR0::IOAGR_GCG_LCLK_CTL0 [PCD 0xa0 IOHC/IOAGR/SDPMUX/IOAPIC clock gating, default 0x1]
        Entry::rmw(0x15b00004, 0xf0000000, 0x00000000).when(Knob::IohcClockGating, Cmp::Eq, 0x1), // ffd230fe IOAGR0::IOAGR_GCG_LCLK_CTL1 [PCD 0xa0 IOHC/IOAGR/SDPMUX/IOAPIC clock gating, default 0x1]
        Entry::rmw(0x15b00004, 0xf0000000, 0xf0000000).when(Knob::IohcClockGating, Cmp::Eq, 0x0), // ffd23115 IOAGR0::IOAGR_GCG_LCLK_CTL1 [PCD 0xa0 IOHC/IOAGR/SDPMUX/IOAPIC clock gating, default 0x1]
        Entry::rmw(0x17500004, 0x00010001, 0x00010001).when(Knob::SstClockGating, Cmp::Eq, 0x1), // ffd2312c SST(NBIO0.SST0)::SST_CLOCK_CTL[0] [PCD 0x8e SST clock gating, default 0x1]
        Entry::rmw(0x17500004, 0x00010001, 0x00000000).when(Knob::SstClockGating, Cmp::Eq, 0x0), // ffd23143 SST(NBIO0.SST0)::SST_CLOCK_CTL[0] [PCD 0x8e SST clock gating, default 0x1]
        Entry::rmw(0x17500004, 0x0000ff00, 0x0000f000).when(Knob::SstClockGating, Cmp::Eq, 0x1), // ffd2315a SST(NBIO0.SST0)::SST_CLOCK_CTL[0] [PCD 0x8e SST clock gating, default 0x1]
        Entry::rmw(0x17500404, 0x00000010, 0x00000010).when(Knob::SstClockGating, Cmp::Eq, 0x1), // ffd23171 SST(NBIO0.SST0)::SST_SION_WRAP_CFG_GCG_LCLK_CTL[0] [PCD 0x8e SST clock gating, default 0x1]
        Entry::rmw(0x17500404, 0x00000010, 0x00000000).when(Knob::SstClockGating, Cmp::Eq, 0x0), // ffd23188 SST(NBIO0.SST0)::SST_SION_WRAP_CFG_GCG_LCLK_CTL[0] [PCD 0x8e SST clock gating, default 0x1]
        Entry::rmw(0x0141e140, 0x000fffff, 0x00000000), // ffd2319f NBIO0.NBIF0.ALT::NBIF_ALT_SION_CTL
        Entry::rmw(0x01403ba8, 0x00000001, 0x00000001).when(Knob::SyshubClockGating, Cmp::Eq, 0x1), // ffd231ad NBIO0.NBIF0.ALT::NBIF_ALT_NGDC_MGCG_CTL [PCD 0x8f SYSHUB (NBIF ALT) clock gating, default 0x1]
        Entry::rmw(0x01811020, 0x00000001, 0x00000001).when(Knob::SyshubClockGating, Cmp::Eq, 0x1), // ffd231c4 NBIO0.NBIF1.ALT::NBIF_ALT_MGCG_CTL_SHCLK [PCD 0x8f SYSHUB (NBIF ALT) clock gating, default 0x1]
        Entry::rmw(0x01410020, 0x00000001, 0x00000001).when(Knob::SyshubClockGating, Cmp::Eq, 0x1), // ffd231db NBIO0.NBIF0.ALT::NBIF_ALT_MGCG_CTL_SCLK [PCD 0x8f SYSHUB (NBIF ALT) clock gating, default 0x1]
        Entry::rmw(0x01810020, 0x00000001, 0x00000001).when(Knob::SyshubClockGating, Cmp::Eq, 0x1), // ffd231f2 NBIO0.NBIF1.ALT::NBIF_ALT_MGCG_CTL_SCLK [PCD 0x8f SYSHUB (NBIF ALT) clock gating, default 0x1]
        Entry::rmw(0x1013a21c, 0x000003fe, 0x00000082), // ffd23209 NBIO0.NBIF0::NBIF_MGCG_CTL_LCLK
        Entry::rmw(0x1053a21c, 0x000003fe, 0x00000082), // ffd23217 NBIO0.NBIF1::NBIF_MGCG_CTL_LCLK
        Entry::rmw(0x1093a21c, 0x000003fe, 0x00000082), // ffd23225 NBIO0.NBIF2::NBIF_MGCG_CTL_LCLK
        Entry::rmw(0x14300100, 0xe0000000, 0x00000000).when(Knob::IohcClockGating, Cmp::Eq, 0x1), // ffd23233 IOAPIC0::IOAPIC_GCG_LCLK_CTL0 [PCD 0xa0 IOHC/IOAGR/SDPMUX/IOAPIC clock gating, default 0x1]
        Entry::rmw(0x10135000, 0x000f0000, 0x00070000), // ffd2324a NBIO0.NBIF0.DEV1.F0::NBIF_FUNC_STRAP0
        Entry::rmw(0x10135000, 0x00f00000, 0x00100000), // ffd23258 NBIO0.NBIF0.DEV1.F0::NBIF_FUNC_STRAP0
        Entry::rmw(0x10136000, 0x000f0000, 0x00070000), // ffd23266 NBIO0.NBIF0.DEV2.F0::NBIF_FUNC_STRAP0
        Entry::rmw(0x10136000, 0x00f00000, 0x00100000), // ffd23274 NBIO0.NBIF0.DEV2.F0::NBIF_FUNC_STRAP0
        Entry::rmw(0x1013a124, 0xffffffff, 0x04040404), // ffd23282 NBIO0.NBIF0::NBIF_GMI_WRR_WEIGHT2
        Entry::rmw(0x1013a128, 0xffffffff, 0x04040404), // ffd23290 NBIO0.NBIF0::NBIF_GMI_WRR_WEIGHT3
        Entry::rmw(0x1053a124, 0xffffffff, 0x04040404), // ffd2329e NBIO0.NBIF1::NBIF_GMI_WRR_WEIGHT2
        Entry::rmw(0x1053a128, 0xffffffff, 0x04040404), // ffd232ac NBIO0.NBIF1::NBIF_GMI_WRR_WEIGHT3
        Entry::rmw(0x1093a124, 0xffffffff, 0x04040404), // ffd232ba NBIO0.NBIF2::NBIF_GMI_WRR_WEIGHT2
        Entry::rmw(0x1093a128, 0xffffffff, 0x04040404), // ffd232c8 NBIO0.NBIF2::NBIF_GMI_WRR_WEIGHT3
        Entry::rmw(0x01410008, 0x00010000, 0x00010000), // ffd232d6 NBIO0.NBIF0.ALT::NBIF_ALT_BGEN_BYP_SOC
        Entry::rmw(0x01403b40, 0x00000200, 0x00000000), // ffd232e4
        Entry::rmw(0x01803b40, 0x00000200, 0x00000000), // ffd232f2
        Entry::rmw(0x01403b44, 0x00000200, 0x00000200), // ffd23300
        Entry::rmw(0x01803b44, 0x00000200, 0x00000200), // ffd2330e
        Entry::rmw(0x01403b48, 0x00000200, 0x00000000), // ffd2331c
        Entry::rmw(0x01803b48, 0x00000200, 0x00000000), // ffd2332a
        Entry::rmw(0x01803b4c, 0x00000200, 0x00000200), // ffd23338
        Entry::rmw(0x10134010, 0x00400000, 0x00400000), // ffd23346 NBIO0.NBIF0.DEV0.F0::NBIF_FUNC_STRAP4
        Entry::rmw(0x10134210, 0x00400000, 0x00400000), // ffd23354 NBIO0.NBIF0.DEV0.F1::NBIF_FUNC_STRAP4
        Entry::rmw(0x10134410, 0x00400000, 0x00400000), // ffd23362 NBIO0.NBIF0.DEV0.F2::NBIF_FUNC_STRAP4
        Entry::rmw(0x10134610, 0x00400000, 0x00400000), // ffd23370 NBIO0.NBIF0.DEV0.F3::NBIF_FUNC_STRAP4
        Entry::rmw(0x10134810, 0x00400000, 0x00400000), // ffd2337e NBIO0.NBIF0.DEV0.F4::NBIF_FUNC_STRAP4
        Entry::rmw(0x10134a10, 0x00400000, 0x00400000), // ffd2338c NBIO0.NBIF0.DEV0.F5::NBIF_FUNC_STRAP4
        Entry::rmw(0x10134c10, 0x00400000, 0x00400000), // ffd2339a NBIO0.NBIF0.DEV0.F6::NBIF_FUNC_STRAP4
        Entry::rmw(0x10135010, 0x00400000, 0x00400000), // ffd233a8 NBIO0.NBIF0.DEV1.F0::NBIF_FUNC_STRAP4
        Entry::rmw(0x10136010, 0x00400000, 0x00400000), // ffd233b6 NBIO0.NBIF0.DEV2.F0::NBIF_FUNC_STRAP4
        Entry::rmw(0x101235cc, 0x00000400, 0x00000400), // ffd233c4 NBIO0.NBIF0::NBIF_PCIEP_STRAP_MISC[0]
        Entry::rmw(0x101311e4, 0x00000400, 0x00000400), // ffd233d2 NBIO0.NBIF0::NBIF_PCIEP_STRAP_MISC_PORT[0]
        Entry::rmw(0x1013400c, 0x00000001, 0x00000000), // ffd233e0 NBIO0.NBIF0.DEV0.F0::NBIF_FUNC_STRAP3
        Entry::rmw(0x1013420c, 0x00000001, 0x00000000), // ffd233ee NBIO0.NBIF0.DEV0.F1::NBIF_FUNC_STRAP3
        Entry::rmw(0x1013440c, 0x00000001, 0x00000000), // ffd233fc NBIO0.NBIF0.DEV0.F2::NBIF_FUNC_STRAP3
        Entry::rmw(0x10131008, 0x00002000, 0x00000000), // ffd2340a NBIO0.NBIF0::NBIF_PORT_STRAP2[0]
        Entry::rmw(0x10534010, 0x00400000, 0x00400000), // ffd23418 NBIO0.NBIF1.DEV0.F0::NBIF_FUNC_STRAP4
        Entry::rmw(0x10534210, 0x00400000, 0x00400000), // ffd23426 NBIO0.NBIF1.DEV0.F1::NBIF_FUNC_STRAP4
        Entry::rmw(0x10534410, 0x00400000, 0x00400000), // ffd23434 NBIO0.NBIF1.DEV0.F2::NBIF_FUNC_STRAP4
        Entry::rmw(0x10534610, 0x00400000, 0x00400000), // ffd23442 NBIO0.NBIF1.DEV0.F3::NBIF_FUNC_STRAP4
        Entry::rmw(0x10534810, 0x00400000, 0x00400000), // ffd23450 NBIO0.NBIF1.DEV0.F4::NBIF_FUNC_STRAP4
        Entry::rmw(0x10534a10, 0x00400000, 0x00400000), // ffd2345e NBIO0.NBIF1.DEV0.F5::NBIF_FUNC_STRAP4
        Entry::rmw(0x10534c10, 0x00400000, 0x00400000), // ffd2346c NBIO0.NBIF1.DEV0.F6::NBIF_FUNC_STRAP4
        Entry::rmw(0x10535010, 0x00400000, 0x00400000), // ffd2347a NBIO0.NBIF1.DEV1.F0::NBIF_FUNC_STRAP4
        Entry::rmw(0x10536010, 0x00400000, 0x00400000), // ffd23488 NBIO0.NBIF1.DEV2.F0::NBIF_FUNC_STRAP4
        Entry::rmw(0x105313e4, 0x00000400, 0x00000400), // ffd23496 NBIO0.NBIF1::NBIF_PCIEP_STRAP_MISC_PORT[1]
        Entry::rmw(0x105315e4, 0x00000400, 0x00000400), // ffd234a4 NBIO0.NBIF1::NBIF_PCIEP_STRAP_MISC_PORT[2]
        Entry::rmw(0x105235cc, 0x00000400, 0x00000400), // ffd234b2 NBIO0.NBIF1::NBIF_PCIEP_STRAP_MISC[0]
        Entry::rmw(0x105311e4, 0x00000400, 0x00000400), // ffd234c0 NBIO0.NBIF1::NBIF_PCIEP_STRAP_MISC_PORT[0]
        Entry::rmw(0x1053400c, 0x00000001, 0x00000000), // ffd234ce NBIO0.NBIF1.DEV0.F0::NBIF_FUNC_STRAP3
        Entry::rmw(0x1053420c, 0x00000001, 0x00000000), // ffd234dc NBIO0.NBIF1.DEV0.F1::NBIF_FUNC_STRAP3
        Entry::rmw(0x1053440c, 0x00000001, 0x00000000), // ffd234ea NBIO0.NBIF1.DEV0.F2::NBIF_FUNC_STRAP3
        Entry::rmw(0x1053460c, 0x00000001, 0x00000000), // ffd234f8 NBIO0.NBIF1.DEV0.F3::NBIF_FUNC_STRAP3
        Entry::rmw(0x1053480c, 0x00000001, 0x00000000), // ffd23506 NBIO0.NBIF1.DEV0.F4::NBIF_FUNC_STRAP3
        Entry::rmw(0x10531008, 0x00002000, 0x00000000), // ffd23514 NBIO0.NBIF1::NBIF_PORT_STRAP2[0]
        Entry::rmw(0x1053500c, 0x00000001, 0x00000000), // ffd23522 NBIO0.NBIF1.DEV1.F0::NBIF_FUNC_STRAP3
        Entry::rmw(0x10531208, 0x00002000, 0x00000000), // ffd23530 NBIO0.NBIF1::NBIF_PORT_STRAP2[1]
        Entry::rmw(0x1053600c, 0x00000001, 0x00000000), // ffd2353e NBIO0.NBIF1.DEV2.F0::NBIF_FUNC_STRAP3
        Entry::rmw(0x10531408, 0x00002000, 0x00000000), // ffd2354c NBIO0.NBIF1::NBIF_PORT_STRAP2[2]
        Entry::rmw(0x10934010, 0x00400000, 0x00400000), // ffd2355a NBIO0.NBIF2.DEV0.F0::NBIF_FUNC_STRAP4
        Entry::rmw(0x10934210, 0x00400000, 0x00400000), // ffd23568 NBIO0.NBIF2.DEV0.F1::NBIF_FUNC_STRAP4
        Entry::rmw(0x10934410, 0x00400000, 0x00400000), // ffd23576 NBIO0.NBIF2.DEV0.F2::NBIF_FUNC_STRAP4
        Entry::rmw(0x10934610, 0x00400000, 0x00400000), // ffd23584 NBIO0.NBIF2.DEV0.F3::NBIF_FUNC_STRAP4
        Entry::rmw(0x10934810, 0x00400000, 0x00400000), // ffd23592 NBIO0.NBIF2.DEV0.F4::NBIF_FUNC_STRAP4
        Entry::rmw(0x10934a10, 0x00400000, 0x00400000), // ffd235a0 NBIO0.NBIF2.DEV0.F5::NBIF_FUNC_STRAP4
        Entry::rmw(0x10934c10, 0x00400000, 0x00400000), // ffd235ae NBIO0.NBIF2.DEV0.F6::NBIF_FUNC_STRAP4
        Entry::rmw(0x10935010, 0x00400000, 0x00400000), // ffd235bc NBIO0.NBIF2.DEV1.F0::NBIF_FUNC_STRAP4
        Entry::rmw(0x10936010, 0x00400000, 0x00400000), // ffd235ca NBIO0.NBIF2.DEV2.F0::NBIF_FUNC_STRAP4
        Entry::rmw(0x13b3c004, 0x00040000, 0x00040000), // ffd235d8 IOHC0.SB::IOHCDEV_SB_BRIDGE_CTL
        Entry::rmw(0x13b38004, 0x00040000, 0x00040000), // ffd235e6 IOHC0.NBIF0::IOHCDEV_NBIF_BRIDGE_CTL[0]
        Entry::rmw(0x13b39004, 0x00040000, 0x00040000), // ffd235f4 IOHC0.NBIF1::IOHCDEV_NBIF_BRIDGE_CTL[0]
        Entry::rmw(0x13b39404, 0x00040000, 0x00040000), // ffd23602 IOHC0.NBIF1::IOHCDEV_NBIF_BRIDGE_CTL[1]
        Entry::rmw(0x13b39804, 0x00040000, 0x00040000), // ffd23610 IOHC0.NBIF1::IOHCDEV_NBIF_BRIDGE_CTL[2]
        Entry::rmw(0x1093400c, 0x00000001, 0x00000000), // ffd2361e NBIO0.NBIF2.DEV0.F0::NBIF_FUNC_STRAP3
        Entry::rmw(0x1093420c, 0x00000001, 0x00000000), // ffd2362c NBIO0.NBIF2.DEV0.F1::NBIF_FUNC_STRAP3
        Entry::rmw(0x1093440c, 0x00000001, 0x00000000), // ffd2363a NBIO0.NBIF2.DEV0.F2::NBIF_FUNC_STRAP3
        Entry::rmw(0x1013a220, 0x00000001, 0x00000001), // ffd23648 NBIO0.NBIF0::NBIF_DS_CTL_LCLK
        Entry::rmw(0x1053a220, 0x00000001, 0x00000001), // ffd23656 NBIO0.NBIF1::NBIF_DS_CTL_LCLK
        Entry::rmw(0x1093a220, 0x00000001, 0x00000001), // ffd23664 NBIO0.NBIF2::NBIF_DS_CTL_LCLK
        Entry::rmw(0x10131804, 0x00000010, 0x00000010), // ffd23672
        Entry::rmw(0x10531804, 0x00000010, 0x00000010), // ffd23680
        Entry::rmw(0x10931804, 0x00000010, 0x00000010), // ffd2368e
        Entry::rmw(0x01410000, 0x80000000, 0x80000000), // ffd2369c NBIO0.NBIF0.ALT::NBIF_ALT_DS_CTL_SOCCLK
        Entry::rmw(0x01810000, 0x80000000, 0x80000000), // ffd236aa NBIO0.NBIF1.ALT::NBIF_ALT_DS_CTL_SOCCLK
        Entry::rmw(0x01811000, 0x80000000, 0x80000000), // ffd236b8 NBIO0.NBIF1.ALT::NBIF_ALT_DS_CTL_SHUBCLK
        Entry::rmw(0x11180070, 0xe0000000, 0xe0000000).when(Knob::PcieCoreFeatureA, Cmp::Eq, 0x1), // ffd236c6 PCIE0.CORE0::PCIE_CORE_PCIE_CTL2 [PCD 0x110 PCIe core 0x70/0x74 feature set A, default 0x1]
        Entry::rmw(0x11180074, 0x80000000, 0x00004000).when(Knob::PcieCoreFeatureA, Cmp::Eq, 0x1), // ffd236dd PCIE0.CORE0::PCIE_CORE_RX_CTL2 [PCD 0x110 PCIe core 0x70/0x74 feature set A, default 0x1]
        Entry::rmw(0x11580070, 0xe0000000, 0xe0000000).when(Knob::PcieCoreFeatureA, Cmp::Eq, 0x1), // ffd236f4 PCIE0.CORE1::PCIE_CORE_PCIE_CTL2 [PCD 0x110 PCIe core 0x70/0x74 feature set A, default 0x1]
        Entry::rmw(0x11580074, 0x80000000, 0x00004000).when(Knob::PcieCoreFeatureA, Cmp::Eq, 0x1), // ffd2370b PCIE0.CORE1::PCIE_CORE_RX_CTL2 [PCD 0x110 PCIe core 0x70/0x74 feature set A, default 0x1]
        Entry::rmw(0x11180070, 0xe0000000, 0x00000000).when(Knob::PcieCoreFeatureA, Cmp::Eq, 0x0), // ffd23722 PCIE0.CORE0::PCIE_CORE_PCIE_CTL2 [PCD 0x110 PCIe core 0x70/0x74 feature set A, default 0x1]
        Entry::rmw(0x11180074, 0x80000000, 0x00000000).when(Knob::PcieCoreFeatureA, Cmp::Eq, 0x0), // ffd23739 PCIE0.CORE0::PCIE_CORE_RX_CTL2 [PCD 0x110 PCIe core 0x70/0x74 feature set A, default 0x1]
        Entry::rmw(0x11580070, 0xe0000000, 0x00000000).when(Knob::PcieCoreFeatureA, Cmp::Eq, 0x0), // ffd23750 PCIE0.CORE1::PCIE_CORE_PCIE_CTL2 [PCD 0x110 PCIe core 0x70/0x74 feature set A, default 0x1]
        Entry::rmw(0x11580074, 0x80000000, 0x00000000).when(Knob::PcieCoreFeatureA, Cmp::Eq, 0x0), // ffd23767 PCIE0.CORE1::PCIE_CORE_RX_CTL2 [PCD 0x110 PCIe core 0x70/0x74 feature set A, default 0x1]
        Entry::rmw(0x11180070, 0x00d00000, 0x00d00000).when(Knob::PcieCoreFeatureB, Cmp::Eq, 0x1), // ffd2377e PCIE0.CORE0::PCIE_CORE_PCIE_CTL2 [PCD 0x111 PCIe core 0x70/0x74 feature set B, default 0x1]
        Entry::rmw(0x11180074, 0x00800000, 0x00002000).when(Knob::PcieCoreFeatureB, Cmp::Eq, 0x1), // ffd23795 PCIE0.CORE0::PCIE_CORE_RX_CTL2 [PCD 0x111 PCIe core 0x70/0x74 feature set B, default 0x1]
        Entry::rmw(0x11580070, 0x00d00000, 0x00d00000).when(Knob::PcieCoreFeatureB, Cmp::Eq, 0x1), // ffd237ac PCIE0.CORE1::PCIE_CORE_PCIE_CTL2 [PCD 0x111 PCIe core 0x70/0x74 feature set B, default 0x1]
        Entry::rmw(0x11580074, 0x00800000, 0x00002000).when(Knob::PcieCoreFeatureB, Cmp::Eq, 0x1), // ffd237c3 PCIE0.CORE1::PCIE_CORE_RX_CTL2 [PCD 0x111 PCIe core 0x70/0x74 feature set B, default 0x1]
        Entry::rmw(0x11180070, 0x00d00000, 0x00000000).when(Knob::PcieCoreFeatureB, Cmp::Eq, 0x0), // ffd237da PCIE0.CORE0::PCIE_CORE_PCIE_CTL2 [PCD 0x111 PCIe core 0x70/0x74 feature set B, default 0x1]
        Entry::rmw(0x11180074, 0x00800000, 0x00000000).when(Knob::PcieCoreFeatureB, Cmp::Eq, 0x0), // ffd237f1 PCIE0.CORE0::PCIE_CORE_RX_CTL2 [PCD 0x111 PCIe core 0x70/0x74 feature set B, default 0x1]
        Entry::rmw(0x11580070, 0x00d00000, 0x00000000).when(Knob::PcieCoreFeatureB, Cmp::Eq, 0x0), // ffd23808 PCIE0.CORE1::PCIE_CORE_PCIE_CTL2 [PCD 0x111 PCIe core 0x70/0x74 feature set B, default 0x1]
        Entry::rmw(0x11580074, 0x00800000, 0x00000000).when(Knob::PcieCoreFeatureB, Cmp::Eq, 0x0), // ffd2381f PCIE0.CORE1::PCIE_CORE_RX_CTL2 [PCD 0x111 PCIe core 0x70/0x74 feature set B, default 0x1]
        Entry::rmw(0x1013100c, 0x00000080, 0x00000080), // ffd23836 NBIO0.NBIF0::NBIF_PORT_STRAP3[0]
        Entry::rmw(0x1053100c, 0x00000080, 0x00000080), // ffd23844 NBIO0.NBIF1::NBIF_PORT_STRAP3[0]
        Entry::rmw(0x1093100c, 0x00000080, 0x00000080), // ffd23852 NBIO0.NBIF2::NBIF_PORT_STRAP3[0]
        Entry::rmw(0x1013120c, 0x00000080, 0x00000080), // ffd23860 NBIO0.NBIF0::NBIF_PORT_STRAP3[1]
        Entry::rmw(0x1053120c, 0x00000080, 0x00000080), // ffd2386e NBIO0.NBIF1::NBIF_PORT_STRAP3[1]
        Entry::rmw(0x1093120c, 0x00000080, 0x00000080), // ffd2387c NBIO0.NBIF2::NBIF_PORT_STRAP3[1]
        Entry::rmw(0x1013140c, 0x00000080, 0x00000080), // ffd2388a NBIO0.NBIF0::NBIF_PORT_STRAP3[2]
        Entry::rmw(0x1053140c, 0x00000080, 0x00000080), // ffd23898 NBIO0.NBIF1::NBIF_PORT_STRAP3[2]
        Entry::rmw(0x1093140c, 0x00000080, 0x00000080), // ffd238a6 NBIO0.NBIF2::NBIF_PORT_STRAP3[2]
        Entry::rmw(0x17500018, 0x00000020, 0x00000020), // ffd238b4 SST(NBIO0.SST0)::SST_DBG0[0]
        Entry::rmw(0x17400018, 0x00000020, 0x00000020), // ffd238c2 SST(NBIO3.SST1)::SST_DBG0[0]
        Entry::rmw(0x1013421c, 0x00700000, 0x00500000).when(Knob::NbifTph, Cmp::Eq, 0x1), // ffd238d0 NBIO0.NBIF0.DEV0.F1::NBIF_FUNC_STRAP7 [PCD 0x136 NBIF function TPH strap, default 0x1]
        Entry::rmw(0x1053421c, 0x00700000, 0x00500000).when(Knob::NbifTph, Cmp::Eq, 0x1), // ffd238e7 NBIO0.NBIF1.DEV0.F1::NBIF_FUNC_STRAP7 [PCD 0x136 NBIF function TPH strap, default 0x1]
        Entry::rmw(0x1093421c, 0x00700000, 0x00500000).when(Knob::NbifTph, Cmp::Eq, 0x1), // ffd238fe NBIO0.NBIF2.DEV0.F1::NBIF_FUNC_STRAP7 [PCD 0x136 NBIF function TPH strap, default 0x1]
        Entry::rmw(0x1013441c, 0x00700000, 0x00500000).when(Knob::NbifTph, Cmp::Eq, 0x1), // ffd23915 NBIO0.NBIF0.DEV0.F2::NBIF_FUNC_STRAP7 [PCD 0x136 NBIF function TPH strap, default 0x1]
        Entry::rmw(0x1053441c, 0x00700000, 0x00500000).when(Knob::NbifTph, Cmp::Eq, 0x1), // ffd2392c NBIO0.NBIF1.DEV0.F2::NBIF_FUNC_STRAP7 [PCD 0x136 NBIF function TPH strap, default 0x1]
        Entry::rmw(0x1093441c, 0x00700000, 0x00500000).when(Knob::NbifTph, Cmp::Eq, 0x1), // ffd23943 NBIO0.NBIF2.DEV0.F2::NBIF_FUNC_STRAP7 [PCD 0x136 NBIF function TPH strap, default 0x1]
        Entry::rmw(0x1013461c, 0x00700000, 0x00500000).when(Knob::NbifTph, Cmp::Eq, 0x1), // ffd2395a NBIO0.NBIF0.DEV0.F3::NBIF_FUNC_STRAP7 [PCD 0x136 NBIF function TPH strap, default 0x1]
        Entry::rmw(0x1053461c, 0x00700000, 0x00500000).when(Knob::NbifTph, Cmp::Eq, 0x1), // ffd23971 NBIO0.NBIF1.DEV0.F3::NBIF_FUNC_STRAP7 [PCD 0x136 NBIF function TPH strap, default 0x1]
        Entry::rmw(0x1093461c, 0x00700000, 0x00500000).when(Knob::NbifTph, Cmp::Eq, 0x1), // ffd23988 NBIO0.NBIF2.DEV0.F3::NBIF_FUNC_STRAP7 [PCD 0x136 NBIF function TPH strap, default 0x1]
        Entry::rmw(0x1013481c, 0x00700000, 0x00500000).when(Knob::NbifTph, Cmp::Eq, 0x1), // ffd2399f NBIO0.NBIF0.DEV0.F4::NBIF_FUNC_STRAP7 [PCD 0x136 NBIF function TPH strap, default 0x1]
        Entry::rmw(0x1053481c, 0x00700000, 0x00500000).when(Knob::NbifTph, Cmp::Eq, 0x1), // ffd239b6 NBIO0.NBIF1.DEV0.F4::NBIF_FUNC_STRAP7 [PCD 0x136 NBIF function TPH strap, default 0x1]
        Entry::rmw(0x1093481c, 0x00700000, 0x00500000).when(Knob::NbifTph, Cmp::Eq, 0x1), // ffd239cd NBIO0.NBIF2.DEV0.F4::NBIF_FUNC_STRAP7 [PCD 0x136 NBIF function TPH strap, default 0x1]
        Entry::rmw(0x10131018, 0x00030000, 0x00010000).when(Knob::NbifTph, Cmp::Eq, 0x1), // ffd239e4 NBIO0.NBIF0::NBIF_PORT_STRAP6[0] [PCD 0x136 NBIF function TPH strap, default 0x1]
        Entry::rmw(0x10531018, 0x00030000, 0x00010000).when(Knob::NbifTph, Cmp::Eq, 0x1), // ffd239fb NBIO0.NBIF1::NBIF_PORT_STRAP6[0] [PCD 0x136 NBIF function TPH strap, default 0x1]
        Entry::rmw(0x10931018, 0x00030000, 0x00010000).when(Knob::NbifTph, Cmp::Eq, 0x1), // ffd23a12 NBIO0.NBIF2::NBIF_PORT_STRAP6[0] [PCD 0x136 NBIF function TPH strap, default 0x1]
        Entry::rmw(0x1013501c, 0x00700000, 0x00500000).when(Knob::NbifTph, Cmp::Eq, 0x1), // ffd23a29 NBIO0.NBIF0.DEV1.F0::NBIF_FUNC_STRAP7 [PCD 0x136 NBIF function TPH strap, default 0x1]
        Entry::rmw(0x1053501c, 0x00700000, 0x00500000).when(Knob::NbifTph, Cmp::Eq, 0x1), // ffd23a40 NBIO0.NBIF1.DEV1.F0::NBIF_FUNC_STRAP7 [PCD 0x136 NBIF function TPH strap, default 0x1]
        Entry::rmw(0x1093501c, 0x00700000, 0x00500000).when(Knob::NbifTph, Cmp::Eq, 0x1), // ffd23a57 NBIO0.NBIF2.DEV1.F0::NBIF_FUNC_STRAP7 [PCD 0x136 NBIF function TPH strap, default 0x1]
        Entry::rmw(0x10131218, 0x00030000, 0x00010000).when(Knob::NbifTph, Cmp::Eq, 0x1), // ffd23a6e NBIO0.NBIF0::NBIF_PORT_STRAP6[1] [PCD 0x136 NBIF function TPH strap, default 0x1]
        Entry::rmw(0x10531218, 0x00030000, 0x00010000).when(Knob::NbifTph, Cmp::Eq, 0x1), // ffd23a85 NBIO0.NBIF1::NBIF_PORT_STRAP6[1] [PCD 0x136 NBIF function TPH strap, default 0x1]
        Entry::rmw(0x10931218, 0x00030000, 0x00010000).when(Knob::NbifTph, Cmp::Eq, 0x1), // ffd23a9c NBIO0.NBIF2::NBIF_PORT_STRAP6[1] [PCD 0x136 NBIF function TPH strap, default 0x1]
        Entry::rmw(0x1013601c, 0x00700000, 0x00500000).when(Knob::NbifTph, Cmp::Eq, 0x1), // ffd23ab3 NBIO0.NBIF0.DEV2.F0::NBIF_FUNC_STRAP7 [PCD 0x136 NBIF function TPH strap, default 0x1]
        Entry::rmw(0x1053601c, 0x00700000, 0x00500000).when(Knob::NbifTph, Cmp::Eq, 0x1), // ffd23aca NBIO0.NBIF1.DEV2.F0::NBIF_FUNC_STRAP7 [PCD 0x136 NBIF function TPH strap, default 0x1]
        Entry::rmw(0x1093601c, 0x00700000, 0x00500000).when(Knob::NbifTph, Cmp::Eq, 0x1), // ffd23ae1 NBIO0.NBIF2.DEV2.F0::NBIF_FUNC_STRAP7 [PCD 0x136 NBIF function TPH strap, default 0x1]
        Entry::rmw(0x10131418, 0x00030000, 0x00010000).when(Knob::NbifTph, Cmp::Eq, 0x1), // ffd23af8 NBIO0.NBIF0::NBIF_PORT_STRAP6[2] [PCD 0x136 NBIF function TPH strap, default 0x1]
        Entry::rmw(0x10531418, 0x00030000, 0x00010000).when(Knob::NbifTph, Cmp::Eq, 0x1), // ffd23b0f NBIO0.NBIF1::NBIF_PORT_STRAP6[2] [PCD 0x136 NBIF function TPH strap, default 0x1]
        Entry::rmw(0x10931418, 0x00030000, 0x00010000).when(Knob::NbifTph, Cmp::Eq, 0x1), // ffd23b26 NBIO0.NBIF2::NBIF_PORT_STRAP6[2] [PCD 0x136 NBIF function TPH strap, default 0x1]
    ];

    /// `gn.sdpmux`: 57 records. Every NBIO quadrant, at the end of the NBIF step (`ffd1e0b0`).
    ///
    /// milan-s8030-v404 AmdNbioBaseGnPei 0ca995f8-17d4-4402-bd37-ee4da6229751, PE sha256 fb16429423b69dd6…,
    /// table VA 0xffd227d0, observed bytes.
    pub static SDPMUX: &[Entry] = &[
        Entry::write(0x04400400, 0x08080808).sdpmux(), // ffd227d0 SDPMUX0::SDPMUX_SION_S0_CLIREQ_BURST_LOW[0]
        Entry::write(0x04400800, 0x08080808).sdpmux(), // ffd227da SDPMUX0::SDPMUX_SION_S0_CLIREQ_BURST_LOW[1]
        Entry::write(0x04400c00, 0x08080808).sdpmux(), // ffd227e4 SDPMUX0::SDPMUX_SION_S0_CLIREQ_BURST_LOW[2]
        Entry::write(0x04401000, 0x08080808).sdpmux(), // ffd227ee SDPMUX0::SDPMUX_SION_S0_CLIREQ_BURST_LOW[3]
        Entry::write(0x04401400, 0x08080808).sdpmux(), // ffd227f8 SDPMUX0::SDPMUX_SION_S0_CLIREQ_BURST_LOW[4]
        Entry::write(0x04400404, 0x08080808).sdpmux(), // ffd22802 SDPMUX0::SDPMUX_SION_S0_CLIREQ_BURST_HI[0]
        Entry::write(0x04400804, 0x08080808).sdpmux(), // ffd2280c SDPMUX0::SDPMUX_SION_S0_CLIREQ_BURST_HI[1]
        Entry::write(0x04400c04, 0x08080808).sdpmux(), // ffd22816 SDPMUX0::SDPMUX_SION_S0_CLIREQ_BURST_HI[2]
        Entry::write(0x04401004, 0x08080808).sdpmux(), // ffd22820 SDPMUX0::SDPMUX_SION_S0_CLIREQ_BURST_HI[3]
        Entry::write(0x04401404, 0x08080808).sdpmux(), // ffd2282a SDPMUX0::SDPMUX_SION_S0_CLIREQ_BURST_HI[4]
        Entry::write(0x04400408, 0x21212121).sdpmux(), // ffd22834 SDPMUX0::SDPMUX_SION_S0_CLIREQ_TIME_LOW[0]
        Entry::write(0x04400808, 0x21212121).sdpmux(), // ffd2283e SDPMUX0::SDPMUX_SION_S0_CLIREQ_TIME_LOW[1]
        Entry::write(0x04400c08, 0x21212121).sdpmux(), // ffd22848 SDPMUX0::SDPMUX_SION_S0_CLIREQ_TIME_LOW[2]
        Entry::write(0x04401008, 0x21212121).sdpmux(), // ffd22852 SDPMUX0::SDPMUX_SION_S0_CLIREQ_TIME_LOW[3]
        Entry::write(0x04401408, 0x21212121).sdpmux(), // ffd2285c SDPMUX0::SDPMUX_SION_S0_CLIREQ_TIME_LOW[4]
        Entry::write(0x0440040c, 0x21212121).sdpmux(), // ffd22866 SDPMUX0::SDPMUX_SION_S0_CLIREQ_TIME_HI[0]
        Entry::write(0x0440080c, 0x21212121).sdpmux(), // ffd22870 SDPMUX0::SDPMUX_SION_S0_CLIREQ_TIME_HI[1]
        Entry::write(0x04400c0c, 0x21212121).sdpmux(), // ffd2287a SDPMUX0::SDPMUX_SION_S0_CLIREQ_TIME_HI[2]
        Entry::write(0x0440100c, 0x21212121).sdpmux(), // ffd22884 SDPMUX0::SDPMUX_SION_S0_CLIREQ_TIME_HI[3]
        Entry::write(0x0440140c, 0x21212121).sdpmux(), // ffd2288e SDPMUX0::SDPMUX_SION_S0_CLIREQ_TIME_HI[4]
        Entry::write(0x04400430, 0x08080808).sdpmux(), // ffd22898 SDPMUX0::SDPMUX_SION_S1_CLIREQ_BURST_LOW[0]
        Entry::write(0x04400830, 0x08080808).sdpmux(), // ffd228a2 SDPMUX0::SDPMUX_SION_S1_CLIREQ_BURST_LOW[1]
        Entry::write(0x04400c30, 0x08080808).sdpmux(), // ffd228ac SDPMUX0::SDPMUX_SION_S1_CLIREQ_BURST_LOW[2]
        Entry::write(0x04401030, 0x08080808).sdpmux(), // ffd228b6 SDPMUX0::SDPMUX_SION_S1_CLIREQ_BURST_LOW[3]
        Entry::write(0x04401430, 0x08080808).sdpmux(), // ffd228c0 SDPMUX0::SDPMUX_SION_S1_CLIREQ_BURST_LOW[4]
        Entry::write(0x04400434, 0x08080808).sdpmux(), // ffd228ca SDPMUX0::SDPMUX_SION_S1_CLIREQ_BURST_HI[0]
        Entry::write(0x04400834, 0x08080808).sdpmux(), // ffd228d4 SDPMUX0::SDPMUX_SION_S1_CLIREQ_BURST_HI[1]
        Entry::write(0x04400c34, 0x08080808).sdpmux(), // ffd228de SDPMUX0::SDPMUX_SION_S1_CLIREQ_BURST_HI[2]
        Entry::write(0x04401034, 0x08080808).sdpmux(), // ffd228e8 SDPMUX0::SDPMUX_SION_S1_CLIREQ_BURST_HI[3]
        Entry::write(0x04401434, 0x08080808).sdpmux(), // ffd228f2 SDPMUX0::SDPMUX_SION_S1_CLIREQ_BURST_HI[4]
        Entry::write(0x04400410, 0x02020202).sdpmux(), // ffd228fc SDPMUX0::SDPMUX_SION_S0_RDRSP_BURST_LOW[0]
        Entry::write(0x04400810, 0x02020202).sdpmux(), // ffd22906 SDPMUX0::SDPMUX_SION_S0_RDRSP_BURST_LOW[1]
        Entry::write(0x04400c10, 0x02020202).sdpmux(), // ffd22910 SDPMUX0::SDPMUX_SION_S0_RDRSP_BURST_LOW[2]
        Entry::write(0x04401010, 0x02020202).sdpmux(), // ffd2291a SDPMUX0::SDPMUX_SION_S0_RDRSP_BURST_LOW[3]
        Entry::write(0x04401410, 0x02020202).sdpmux(), // ffd22924 SDPMUX0::SDPMUX_SION_S0_RDRSP_BURST_LOW[4]
        Entry::write(0x04400414, 0x02020202).sdpmux(), // ffd2292e SDPMUX0::SDPMUX_SION_S0_RDRSP_BURST_HI[0]
        Entry::write(0x04400814, 0x02020202).sdpmux(), // ffd22938 SDPMUX0::SDPMUX_SION_S0_RDRSP_BURST_HI[1]
        Entry::write(0x04400c14, 0x02020202).sdpmux(), // ffd22942 SDPMUX0::SDPMUX_SION_S0_RDRSP_BURST_HI[2]
        Entry::write(0x04401014, 0x02020202).sdpmux(), // ffd2294c SDPMUX0::SDPMUX_SION_S0_RDRSP_BURST_HI[3]
        Entry::write(0x04401414, 0x02020202).sdpmux(), // ffd22956 SDPMUX0::SDPMUX_SION_S0_RDRSP_BURST_HI[4]
        Entry::write(0x04400440, 0x02020202).sdpmux(), // ffd22960 SDPMUX0::SDPMUX_SION_S1_RDRSP_BURST_LOW[0]
        Entry::write(0x04400840, 0x02020202).sdpmux(), // ffd2296a SDPMUX0::SDPMUX_SION_S1_RDRSP_BURST_LOW[1]
        Entry::write(0x04400c40, 0x02020202).sdpmux(), // ffd22974 SDPMUX0::SDPMUX_SION_S1_RDRSP_BURST_LOW[2]
        Entry::write(0x04401040, 0x02020202).sdpmux(), // ffd2297e SDPMUX0::SDPMUX_SION_S1_RDRSP_BURST_LOW[3]
        Entry::write(0x04401440, 0x02020202).sdpmux(), // ffd22988 SDPMUX0::SDPMUX_SION_S1_RDRSP_BURST_LOW[4]
        Entry::write(0x04400444, 0x02020202).sdpmux(), // ffd22992 SDPMUX0::SDPMUX_SION_S1_RDRSP_BURST_HI[0]
        Entry::write(0x04400844, 0x02020202).sdpmux(), // ffd2299c SDPMUX0::SDPMUX_SION_S1_RDRSP_BURST_HI[1]
        Entry::write(0x04400c44, 0x02020202).sdpmux(), // ffd229a6 SDPMUX0::SDPMUX_SION_S1_RDRSP_BURST_HI[2]
        Entry::write(0x04401044, 0x02020202).sdpmux(), // ffd229b0 SDPMUX0::SDPMUX_SION_S1_RDRSP_BURST_HI[3]
        Entry::write(0x04401444, 0x02020202).sdpmux(), // ffd229ba SDPMUX0::SDPMUX_SION_S1_RDRSP_BURST_HI[4]
        Entry::write(0x13b14884, 0x00000040).sdpmux(), // ffd229c4 IOHC0::IOHC_SION_Sn_CLI_NP_DEFICIT[1]
        Entry::write(0x13b14c88, 0x00000040).sdpmux(), // ffd229ce IOHC0::IOHC_SION_Sn_CLI_NP_DEFICIT[2]
        Entry::write(0x13b1508c, 0x00000040).sdpmux(), // ffd229d8 IOHC0::IOHC_SION_Sn_CLI_NP_DEFICIT[3]
        Entry::write(0x13b15490, 0x00000040).sdpmux(), // ffd229e2 IOHC0::IOHC_SION_Sn_CLI_NP_DEFICIT[4]
        Entry::write(0x13b14480, 0x00000040).sdpmux(), // ffd229ec IOHC0::IOHC_SION_Sn_CLI_NP_DEFICIT[0]
        Entry::rmw(0x04400008, 0xffff80ff, 0xffff80ff).sdpmux(), // ffd229f6 SDPMUX0::SDPMUX_SDP_PORT_CTL
        Entry::rmw(0x04401498, 0x000000ff, 0x00000011).sdpmux(), // ffd22a04 SDPMUX0::SDPMUX_SION_LLWD_THRESH
    ];

    /// `gn.iommu`: 52 records. Every NBIO quadrant (`AmdNbioIOMMUGNPei`).
    ///
    /// milan-s8030-v404 AmdNbioIOMMUGNPei fd022ae6-cf36-42f8-e360-2309237257b9, PE sha256 31027ab9758982a5…,
    /// table VA 0xffd27cf4, observed bytes.
    pub static IOMMU: &[Entry] = &[
        Entry::rmw(0x13f0007c, 0x00000007, 0x00000000), // ffd27cf4 IOMMUL2::D0F2x7C (PPR 55570)
        Entry::rmw(0x13f00050, 0x00400000, 0x00000000), // ffd27d02 IOMMUL2::IOMMU_CAP_MISC (D0F2x50) (PPR 55570)
        Entry::rmw(0x13f00084, 0x00100000, 0x00100000), // ffd27d10 IOMMUL2::IOMMU_MMIO_CONTROL1_W (D0F2x84) (PPR 55570)
        Entry::rmw(0x147000c8, 0x00000005, 0x00000005), // ffd27d1e IOMMUL1@0x14700000::L1_CNTRL_4 (PPR 55570)
        Entry::rmw(0x14b000c8, 0x00000005, 0x00000005), // ffd27d2c IOMMUL1@0x14b00000::L1_CNTRL_4 (PPR 55570)
        Entry::rmw(0x14f000c8, 0x00000005, 0x00000005), // ffd27d3a IOMMUL1@0x14f00000::L1_CNTRL_4 (PPR 55570)
        Entry::rmw(0x153000c8, 0x00000005, 0x00000005), // ffd27d48 IOMMUL1@0x15300000::L1_CNTRL_4 (PPR 55570)
        Entry::rmw(0x1470001c, 0x00021040, 0x00001040), // ffd27d56 IOMMUL1@0x14700000::L1_MISC_CNTRL_1 (PPR 55570)
        Entry::rmw(0x14b0001c, 0x00021040, 0x00001040), // ffd27d64 IOMMUL1@0x14b00000::L1_MISC_CNTRL_1 (PPR 55570)
        Entry::rmw(0x14f0001c, 0x00021040, 0x00001040), // ffd27d72 IOMMUL1@0x14f00000::L1_MISC_CNTRL_1 (PPR 55570)
        Entry::rmw(0x1530001c, 0x00021040, 0x00001040), // ffd27d80 IOMMUL1@0x15300000::L1_MISC_CNTRL_1 (PPR 55570)
        Entry::rmw(0x1470009c, 0x00000006, 0x00000006), // ffd27d8e IOMMUL1@0x14700000::L1_FEATURE_CNTRL (PPR 55570)
        Entry::rmw(0x14b0009c, 0x00000006, 0x00000006), // ffd27d9c IOMMUL1@0x14b00000::L1_FEATURE_CNTRL (PPR 55570)
        Entry::rmw(0x14f0009c, 0x00000006, 0x00000006), // ffd27daa IOMMUL1@0x14f00000::L1_FEATURE_CNTRL (PPR 55570)
        Entry::rmw(0x1530009c, 0x00000006, 0x00000006), // ffd27db8 IOMMUL1@0x15300000::L1_FEATURE_CNTRL (PPR 55570)
        Entry::rmw(0x14700038, 0x1f000000, 0x19000000), // ffd27dc6 IOMMUL1@0x14700000::L1_CNTRL_2 (PPR 55570)
        Entry::rmw(0x14b00038, 0x1f000000, 0x19000000), // ffd27dd4 IOMMUL1@0x14b00000::L1_CNTRL_2 (PPR 55570)
        Entry::rmw(0x14f00038, 0x1f000000, 0x19000000), // ffd27de2 IOMMUL1@0x14f00000::L1_CNTRL_2 (PPR 55570)
        Entry::rmw(0x15300038, 0x1f000000, 0x19000000), // ffd27df0 IOMMUL1@0x15300000::L1_CNTRL_2 (PPR 55570)
        Entry::rmw(0x147000d4, 0x00000001, 0x00000001), // ffd27dfe IOMMUL1@0x14700000::L1_SDP_CLKREQ_CNTRL (PPR 55570)
        Entry::rmw(0x14b000d4, 0x00000001, 0x00000001), // ffd27e0c IOMMUL1@0x14b00000::L1_SDP_CLKREQ_CNTRL (PPR 55570)
        Entry::rmw(0x14f000d4, 0x00000001, 0x00000001), // ffd27e1a IOMMUL1@0x14f00000::L1_SDP_CLKREQ_CNTRL (PPR 55570)
        Entry::rmw(0x153000d4, 0x00000001, 0x00000001), // ffd27e28 IOMMUL1@0x15300000::L1_SDP_CLKREQ_CNTRL (PPR 55570)
        Entry::rmw(0x13f01200, 0x00000001, 0x00000001), // ffd27e36 IOMMUL2::L2_ERR_RULE_CONTROL_0 (PPR 55570)
        Entry::rmw(0x157000c0, 0x00000001, 0x00000001), // ffd27e44
        Entry::rmw(0x157000d0, 0x00007f7f, 0x00004949), // ffd27e52 IOMMUL2::L2_L2A_PGSIZE_CONTROL (PPR 55570)
        Entry::rmw(0x13f01250, 0x00007f7f, 0x00004949), // ffd27e60 IOMMUL2::L2_L2B_PGSIZE_CONTROL (PPR 55570)
        Entry::rmw(0x13f01130, 0x0007f000, 0x00049000), // ffd27e6e IOMMUL2::L2_CONTROL_5 (PPR 55570)
        Entry::rmw(0x13f0111c, 0x00000007, 0x00000005), // ffd27e7c
        Entry::rmw(0x13f01158, 0x00000006, 0x00000002), // ffd27e8a IOMMUL2::L2_CP_CONTROL (PPR 55570)
        Entry::rmw(0x13f0114c, 0x00000001, 0x00000000), // ffd27e98 IOMMUL2::L2B_UPDATE_FILTER_CNTL (PPR 55570)
        Entry::rmw(0x15700088, 0x00000001, 0x00000000), // ffd27ea6 IOMMUL2::L2A_UPDATE_FILTER_CNTL (PPR 55570)
        Entry::rmw(0x13f01150, 0x02007140, 0x02007140), // ffd27eb4 IOMMUL2::L2_TW_CONTROL (PPR 55570)
        Entry::rmw(0x13f01150, 0x00010000, 0x00010000).when(Knob::IommuL2TwBit16, Cmp::Eq, 0x1), // ffd27ec2 IOMMUL2::L2_TW_CONTROL (PPR 55570) [PCD 0x137 IOMMU L2_TW_CONTROL bit16, default 0x1]
        Entry::rmw(0x1470001c, 0x70000000, 0x70000000), // ffd27ed9 IOMMUL1@0x14700000::L1_MISC_CNTRL_1 (PPR 55570)
        Entry::rmw(0x14b0001c, 0x70000000, 0x70000000), // ffd27ee7 IOMMUL1@0x14b00000::L1_MISC_CNTRL_1 (PPR 55570)
        Entry::rmw(0x1530001c, 0x70000000, 0x70000000), // ffd27ef5 IOMMUL1@0x15300000::L1_MISC_CNTRL_1 (PPR 55570)
        Entry::rmw(0x14f0001c, 0x70000000, 0x70000000), // ffd27f03 IOMMUL1@0x14f00000::L1_MISC_CNTRL_1 (PPR 55570)
        Entry::rmw(0x157000cc, 0x00000007, 0x00000000).when(Knob::IommuL2ClockGating, Cmp::Eq, 0x1), // ffd27f11 IOMMUL2::L2_L2A_CK_GATE_CONTROL (PPR 55570) [PCD 0xa2 IOMMU L2 clock gating, default 0x1]
        Entry::rmw(0x157000cc, 0x00000007, 0x00000007).when(Knob::IommuL2ClockGating, Cmp::Eq, 0x0), // ffd27f28 IOMMUL2::L2_L2A_CK_GATE_CONTROL (PPR 55570) [PCD 0xa2 IOMMU L2 clock gating, default 0x1]
        Entry::rmw(0x13f01240, 0x0000000f, 0x00000000).when(Knob::IommuL2ClockGating, Cmp::Eq, 0x1), // ffd27f3f IOMMUL2::L2_L2B_CK_GATE_CONTROL (PPR 55570) [PCD 0xa2 IOMMU L2 clock gating, default 0x1]
        Entry::rmw(0x13f01240, 0x0000000f, 0x0000000f).when(Knob::IommuL2ClockGating, Cmp::Eq, 0x0), // ffd27f56 IOMMUL2::L2_L2B_CK_GATE_CONTROL (PPR 55570) [PCD 0xa2 IOMMU L2 clock gating, default 0x1]
        Entry::rmw(0x153000cc, 0x807fff70, 0x80107f70).when(Knob::IommuL1ClockGating, Cmp::Eq, 0x1), // ffd27f6d IOMMUL1@0x15300000::L1_CLKCNTRL_0 (PPR 55570) [PCD 0xa1 IOMMU L1 clock gating, default 0x1]
        Entry::rmw(0x153000cc, 0x80007f70, 0x00000000).when(Knob::IommuL1ClockGating, Cmp::Eq, 0x0), // ffd27f84 IOMMUL1@0x15300000::L1_CLKCNTRL_0 (PPR 55570) [PCD 0xa1 IOMMU L1 clock gating, default 0x1]
        Entry::rmw(0x14f000cc, 0x807fff70, 0x80107f70).when(Knob::IommuL1ClockGating, Cmp::Eq, 0x1), // ffd27f9b IOMMUL1@0x14f00000::L1_CLKCNTRL_0 (PPR 55570) [PCD 0xa1 IOMMU L1 clock gating, default 0x1]
        Entry::rmw(0x14f000cc, 0x80007f70, 0x00000000).when(Knob::IommuL1ClockGating, Cmp::Eq, 0x0), // ffd27fb2 IOMMUL1@0x14f00000::L1_CLKCNTRL_0 (PPR 55570) [PCD 0xa1 IOMMU L1 clock gating, default 0x1]
        Entry::rmw(0x147000cc, 0x807fff70, 0x80107f70).when(Knob::IommuL1ClockGating, Cmp::Eq, 0x1), // ffd27fc9 IOMMUL1@0x14700000::L1_CLKCNTRL_0 (PPR 55570) [PCD 0xa1 IOMMU L1 clock gating, default 0x1]
        Entry::rmw(0x147000cc, 0x80007f70, 0x00000000).when(Knob::IommuL1ClockGating, Cmp::Eq, 0x0), // ffd27fe0 IOMMUL1@0x14700000::L1_CLKCNTRL_0 (PPR 55570) [PCD 0xa1 IOMMU L1 clock gating, default 0x1]
        Entry::rmw(0x14b000cc, 0x807fff70, 0x80107f70).when(Knob::IommuL1ClockGating, Cmp::Eq, 0x1), // ffd27ff7 IOMMUL1@0x14b00000::L1_CLKCNTRL_0 (PPR 55570) [PCD 0xa1 IOMMU L1 clock gating, default 0x1]
        Entry::rmw(0x14b000cc, 0x80007f70, 0x00000000).when(Knob::IommuL1ClockGating, Cmp::Eq, 0x0), // ffd2800e IOMMUL1@0x14b00000::L1_CLKCNTRL_0 (PPR 55570) [PCD 0xa1 IOMMU L1 clock gating, default 0x1]
        Entry::rmw(0x13b10034, 0x00000001, 0x00000000).when(Knob::IommuEnable, Cmp::Eq, 0x0), // ffd28025 [PCD 0x1b0 IOMMU enable, default 0x1]
        Entry::rmw(0x153000dc, 0x00000020, 0x00000020).when(Knob::IommuXtGa, Cmp::Ne, 0x1), // ffd2803c [PCD 0x2c IOMMU XT/GA (!=1 enables), default 0xff]
    ];

    /// `gn.am4`: 34 records. Package class 4 (AM4) instead of `SOCKET`: never selected on SP3.
    ///
    /// milan-s8030-v404 AmdNbioBaseGnPei 0ca995f8-17d4-4402-bd37-ee4da6229751, PE sha256 fb16429423b69dd6…,
    /// table VA 0xffd22570, observed bytes.
    pub static SOCKET_AM4: &[Entry] = &[
        Entry::rmw(0x10134200, 0x10000000, 0x00000000), // ffd22570 NBIO0.NBIF0.DEV0.F1::NBIF_FUNC_STRAP0
        Entry::rmw(0x1013a008, 0x00000002, 0x00000000), // ffd2257e NBIO0.NBIF0::NBIF_INTR_LINE_EN
        Entry::rmw(0x10134400, 0x10000000, 0x00000000), // ffd2258c NBIO0.NBIF0.DEV0.F2::NBIF_FUNC_STRAP0
        Entry::rmw(0x1013a008, 0x00000004, 0x00000000), // ffd2259a NBIO0.NBIF0::NBIF_INTR_LINE_EN
        Entry::rmw(0x10534800, 0x10000000, 0x10000000).when(Knob::HdAudio, Cmp::Eq, 0x1), // ffd225a8 NBIO0.NBIF1.DEV0.F4::NBIF_FUNC_STRAP0 [PCD 0x1ad HD audio (NBIO3 NBIF1 F4) enable, default 0x0]
        Entry::rmw(0x1053a008, 0x00000010, 0x00000010).when(Knob::HdAudio, Cmp::Eq, 0x1), // ffd225bf NBIO0.NBIF1::NBIF_INTR_LINE_EN [PCD 0x1ad HD audio (NBIO3 NBIF1 F4) enable, default 0x0]
        Entry::rmw(0x10534800, 0x10000000, 0x00000000).when(Knob::HdAudio, Cmp::Eq, 0x0), // ffd225d6 NBIO0.NBIF1.DEV0.F4::NBIF_FUNC_STRAP0 [PCD 0x1ad HD audio (NBIO3 NBIF1 F4) enable, default 0x0]
        Entry::rmw(0x1053a008, 0x00000010, 0x00000000).when(Knob::HdAudio, Cmp::Eq, 0x0), // ffd225ed NBIO0.NBIF1::NBIF_INTR_LINE_EN [PCD 0x1ad HD audio (NBIO3 NBIF1 F4) enable, default 0x0]
        Entry::rmw(0x10534400, 0x10000000, 0x00000000), // ffd22604 NBIO0.NBIF1.DEV0.F2::NBIF_FUNC_STRAP0
        Entry::rmw(0x1053a008, 0x00000004, 0x00000000), // ffd22612 NBIO0.NBIF1::NBIF_INTR_LINE_EN
        Entry::rmw(0x10534200, 0x10000000, 0x10000000), // ffd22620 NBIO0.NBIF1.DEV0.F1::NBIF_FUNC_STRAP0
        Entry::rmw(0x1053a008, 0x00000002, 0x00000002), // ffd2262e NBIO0.NBIF1::NBIF_INTR_LINE_EN
        Entry::rmw(0x1053a008, 0x00000008, 0x00000008), // ffd2263c NBIO0.NBIF1::NBIF_INTR_LINE_EN
        Entry::rmw(0x10535000, 0x10000000, 0x10000000), // ffd2264a NBIO0.NBIF1.DEV1.F0::NBIF_FUNC_STRAP0
        Entry::rmw(0x1053a008, 0x00000100, 0x00000100), // ffd22658 NBIO0.NBIF1::NBIF_INTR_LINE_EN
        Entry::rmw(0x10536000, 0x10000000, 0x10000000), // ffd22666 NBIO0.NBIF1.DEV2.F0::NBIF_FUNC_STRAP0
        Entry::rmw(0x1053a008, 0x00010000, 0x00010000), // ffd22674 NBIO0.NBIF1::NBIF_INTR_LINE_EN
        Entry::rmw(0x17100004, 0x00010001, 0x00010001).when(Knob::SstClockGating, Cmp::Eq, 0x1), // ffd22682 [PCD 0x8e SST clock gating, default 0x1]
        Entry::rmw(0x17100004, 0x00010001, 0x00000000).when(Knob::SstClockGating, Cmp::Eq, 0x0), // ffd22699 [PCD 0x8e SST clock gating, default 0x1]
        Entry::rmw(0x17100004, 0x0000ff00, 0x0000f000).when(Knob::SstClockGating, Cmp::Eq, 0x1), // ffd226b0 [PCD 0x8e SST clock gating, default 0x1]
        Entry::rmw(0x17100404, 0x00000010, 0x00000010).when(Knob::SstClockGating, Cmp::Eq, 0x1), // ffd226c7 [PCD 0x8e SST clock gating, default 0x1]
        Entry::rmw(0x17100404, 0x00000010, 0x00000000).when(Knob::SstClockGating, Cmp::Eq, 0x0), // ffd226de [PCD 0x8e SST clock gating, default 0x1]
        Entry::rmw(0x1013a21c, 0x00000001, 0x00000001).when(Knob::NbifClockGating, Cmp::Eq, 0x1), // ffd226f5 NBIO0.NBIF0::NBIF_MGCG_CTL_LCLK [PCD 0x85 NBIF clock gating (0x3a21c bit0), default 0x1]
        Entry::rmw(0x1053a21c, 0x00000001, 0x00000001).when(Knob::NbifClockGating, Cmp::Eq, 0x1), // ffd2270c NBIO0.NBIF1::NBIF_MGCG_CTL_LCLK [PCD 0x85 NBIF clock gating (0x3a21c bit0), default 0x1]
        Entry::rmw(0x1093a21c, 0x00000001, 0x00000001).when(Knob::NbifClockGating, Cmp::Eq, 0x1), // ffd22723 NBIO0.NBIF2::NBIF_MGCG_CTL_LCLK [PCD 0x85 NBIF clock gating (0x3a21c bit0), default 0x1]
        Entry::rmw(0x01803ba8, 0x00000001, 0x00000001).when(Knob::SyshubClockGating, Cmp::Eq, 0x1), // ffd2273a NBIO0.NBIF1.ALT::NBIF_ALT_NGDC_MGCG_CTL [PCD 0x8f SYSHUB (NBIF ALT) clock gating, default 0x1]
        Entry::rmw(0x101235cc, 0x00000400, 0x00000400), // ffd22751 NBIO0.NBIF0::NBIF_PCIEP_STRAP_MISC[0]
        Entry::rmw(0x105235cc, 0x00000400, 0x00000400), // ffd2275f NBIO0.NBIF1::NBIF_PCIEP_STRAP_MISC[0]
        Entry::rmw(0x109235cc, 0x00000400, 0x00000400), // ffd2276d NBIO0.NBIF2::NBIF_PCIEP_STRAP_MISC[0]
        Entry::rmw(0x105313e4, 0x00000400, 0x00000400), // ffd2277b NBIO0.NBIF1::NBIF_PCIEP_STRAP_MISC_PORT[1]
        Entry::rmw(0x105315e4, 0x00000400, 0x00000400), // ffd22789 NBIO0.NBIF1::NBIF_PCIEP_STRAP_MISC_PORT[2]
        Entry::rmw(0x10131800, 0x80000000, 0x80000000), // ffd22797
        Entry::rmw(0x10531800, 0x80000000, 0x80000000), // ffd227a5
        Entry::rmw(0x10931800, 0x80000000, 0x80000000), // ffd227b3
    ];

    /// SMN apertures that AGESA skips when a fuse bit is set:
    /// `(fuse word (0 = SMN 0x5D148, 1 = 0x5D14C), mask, 1 MiB aperture)`.
    /// AmdNbioBaseGnPei `ffd244b0` (36 × {reg, mask, flag, aperture}), observed bytes;
    /// the filter is `ffd1f4c5`/`ffd1f48a` (NBIO_SMU §3.1).
    pub static FUSE_APERTURES: [(u8, u32, u32); 36] = [
        (0, 0x00080000, 0x10100000),
        (0, 0x00100000, 0x10200000),
        (0, 0x00200000, 0x10300000),
        (0, 0x00400000, 0x10400000),
        (0, 0x01000000, 0x10600000),
        (0, 0x08000000, 0x10900000),
        (0, 0x10000000, 0x10a00000),
        (0, 0x20000000, 0x10b00000),
        (0, 0x40000000, 0x10c00000),
        (0, 0x00010000, 0x17600000),
        (0, 0x00000010, 0x14000000),
        (0, 0x00000080, 0x14f00000),
        (0, 0x00000100, 0x15000000),
        (0, 0x00000200, 0x15100000),
        (0, 0x00000400, 0x15200000),
        (0, 0x00001000, 0x14c00000),
        (0, 0x00001000, 0x14800000),
        (0, 0x00010000, 0x15400000),
        (0, 0x00010000, 0x14400000),
        (0, 0x00010000, 0x02900000),
        (1, 0x00000080, 0x11100000),
        (1, 0x00000100, 0x11200000),
        (1, 0x00000200, 0x11300000),
        (1, 0x00001000, 0x11600000),
        (1, 0x00004000, 0x11800000),
        (0, 0x00080000, 0x01400000),
        (0, 0x00100000, 0x01500000),
        (0, 0x00200000, 0x01600000),
        (0, 0x00400000, 0x01700000),
        (0, 0x01000000, 0x01900000),
        (1, 0x00000080, 0x14700000),
        (1, 0x00000100, 0x14800000),
        (1, 0x00001000, 0x14c00000),
        (1, 0x00000200, 0x14900000),
        (1, 0x00004000, 0x14e00000),
        (0, 0x00001000, 0x04e00000),
    ];
}

pub mod am4 {
    use crate::nbio::table::{Cmp, Entry, Knob};

    /// AmdNbioBaseSspPei (a67a75d2-ccce-49c1-1bcd-61c310527e89), MSI table VA 0x09e1d820.
    pub static SOCKET: &[Entry] = &[
        Entry::rmw(0x10134200, 0x10000000, 0x00000000), // 09e1d820
        Entry::rmw(0x1013a008, 0x00000002, 0x00000000), // 09e1d82e
        Entry::rmw(0x10134400, 0x10000000, 0x00000000), // 09e1d83c
        Entry::rmw(0x1013a008, 0x00000004, 0x00000000), // 09e1d84a
        Entry::rmw(0x10534800, 0x10000000, 0x10000000).when(Knob::HdAudio, Cmp::Eq, 1), // 09e1d858
        Entry::rmw(0x1053a008, 0x00000010, 0x00000010).when(Knob::HdAudio, Cmp::Eq, 1), // 09e1d86f
        Entry::rmw(0x10534800, 0x10000000, 0x00000000).when(Knob::HdAudio, Cmp::Eq, 0), // 09e1d886
        Entry::rmw(0x1053a008, 0x00000010, 0x00000000).when(Knob::HdAudio, Cmp::Eq, 0), // 09e1d89d
        Entry::rmw(0x10534400, 0x10000000, 0x00000000), // 09e1d8b4
        Entry::rmw(0x1053a008, 0x00000004, 0x00000000), // 09e1d8c2
        Entry::rmw(0x10534200, 0x10000000, 0x10000000), // 09e1d8d0
        Entry::rmw(0x1053a008, 0x00000002, 0x00000002), // 09e1d8de
        Entry::rmw(0x1053a008, 0x00000008, 0x00000008), // 09e1d8ec
        Entry::rmw(0x10535000, 0x10000000, 0x10000000), // 09e1d8fa
        Entry::rmw(0x1053a008, 0x00000100, 0x00000100), // 09e1d908
        Entry::rmw(0x10536000, 0x10000000, 0x10000000), // 09e1d916
        Entry::rmw(0x1053a008, 0x00010000, 0x00010000), // 09e1d924
        Entry::rmw(0x17100004, 0x00010001, 0x00010001).when(Knob::SstClockGating, Cmp::Eq, 1), // 09e1d932
        Entry::rmw(0x17100004, 0x00010001, 0x00000000).when(Knob::SstClockGating, Cmp::Eq, 0), // 09e1d949
        Entry::rmw(0x17100004, 0x0000ff00, 0x0000f000).when(Knob::SstClockGating, Cmp::Eq, 1), // 09e1d960
        Entry::rmw(0x17100404, 0x00000010, 0x00000010).when(Knob::SstClockGating, Cmp::Eq, 1), // 09e1d977
        Entry::rmw(0x17100404, 0x00000010, 0x00000000).when(Knob::SstClockGating, Cmp::Eq, 0), // 09e1d98e
        Entry::rmw(0x1013a21c, 0x00000001, 0x00000001).when(Knob::NbifClockGating, Cmp::Eq, 1), // 09e1d9a5
        Entry::rmw(0x1053a21c, 0x00000001, 0x00000001).when(Knob::NbifClockGating, Cmp::Eq, 1), // 09e1d9bc
        Entry::rmw(0x1093a21c, 0x00000001, 0x00000001).when(Knob::NbifClockGating, Cmp::Eq, 1), // 09e1d9d3
        Entry::rmw(0x01803ba8, 0x00000001, 0x00000001).when(Knob::SyshubClockGating, Cmp::Eq, 1), // 09e1d9ea
        Entry::rmw(0x101235cc, 0x00000400, 0x00000400), // 09e1da01
        Entry::rmw(0x105235cc, 0x00000400, 0x00000400), // 09e1da0f
        Entry::rmw(0x109235cc, 0x00000400, 0x00000400), // 09e1da1d
        Entry::rmw(0x105313e4, 0x00000400, 0x00000400), // 09e1da2b
        Entry::rmw(0x105315e4, 0x00000400, 0x00000400), // 09e1da39
        Entry::rmw(0x10131800, 0x80000000, 0x80000000), // 09e1da47
        Entry::rmw(0x10531800, 0x80000000, 0x80000000), // 09e1da55
        Entry::rmw(0x10931800, 0x80000000, 0x80000000), // 09e1da63
        Entry::rmw(0x1013a010, 0x10000000, 0x10000000), // 09e1da71
        Entry::rmw(0x1053a010, 0x10000000, 0x10000000), // 09e1da7f
        Entry::rmw(0x1093a010, 0x10000000, 0x10000000), // 09e1da8d
    ];

    /// AmdNbioBaseSspPei (a67a75d2-ccce-49c1-1bcd-61c310527e89), MSI table VA 0x09e1dcd0.
    pub static NBIO: &[Entry] = &[
        Entry::rmw(0x13b10118, 0x00000001, 0x00000002), // 09e1dcd0
        Entry::rmw(0x13b10230, 0x00000003, 0x00000001), // 09e1dcde
        Entry::rmw(0x13b10028, 0x0fffffff, 0x02620006), // 09e1dcec
        Entry::write(0x13b14400, 0x08080808), // 09e1dcfa
        Entry::write(0x13b14804, 0x08080808), // 09e1dd04
        Entry::write(0x13b14c08, 0x08080808), // 09e1dd0e
        Entry::write(0x13b1500c, 0x08080808), // 09e1dd18
        Entry::write(0x13b15410, 0x08080808), // 09e1dd22
        Entry::write(0x13b15814, 0x08080808), // 09e1dd2c
        Entry::write(0x13b15c18, 0x08080808), // 09e1dd36
        Entry::write(0x13b14404, 0x08080808), // 09e1dd40
        Entry::write(0x13b14808, 0x08080808), // 09e1dd4a
        Entry::write(0x13b14c0c, 0x08080808), // 09e1dd54
        Entry::write(0x13b15010, 0x08080808), // 09e1dd5e
        Entry::write(0x13b15414, 0x08080808), // 09e1dd68
        Entry::write(0x13b15818, 0x08080808), // 09e1dd72
        Entry::write(0x13b15c1c, 0x08080808), // 09e1dd7c
        Entry::write(0x13b14408, 0x21212121), // 09e1dd86
        Entry::write(0x13b1480c, 0x21212121), // 09e1dd90
        Entry::write(0x13b14c10, 0x21212121), // 09e1dd9a
        Entry::write(0x13b1440c, 0x21212121), // 09e1dda4
        Entry::write(0x13b14810, 0x21212121), // 09e1ddae
        Entry::write(0x13b14c14, 0x21212121), // 09e1ddb8
        Entry::write(0x13b15014, 0x84218421), // 09e1ddc2
        Entry::write(0x13b15418, 0x84218421), // 09e1ddcc
        Entry::write(0x13b15018, 0x84218421), // 09e1ddd6
        Entry::write(0x13b1541c, 0x84218421), // 09e1dde0
        Entry::write(0x13b1581c, 0x85218521), // 09e1ddea
        Entry::write(0x13b15820, 0x85218521), // 09e1ddf4
        Entry::write(0x13b14430, 0x08080808), // 09e1ddfe
        Entry::write(0x13b14834, 0x08080808), // 09e1de08
        Entry::write(0x13b14c38, 0x08080808), // 09e1de12
        Entry::write(0x13b1503c, 0x08080808), // 09e1de1c
        Entry::write(0x13b15440, 0x08080808), // 09e1de26
        Entry::write(0x13b15844, 0x08080808), // 09e1de30
        Entry::write(0x13b15c48, 0x08080808), // 09e1de3a
        Entry::write(0x13b14434, 0x08080808), // 09e1de44
        Entry::write(0x13b14838, 0x08080808), // 09e1de4e
        Entry::write(0x13b14c3c, 0x08080808), // 09e1de58
        Entry::write(0x13b15040, 0x08080808), // 09e1de62
        Entry::write(0x13b15444, 0x08080808), // 09e1de6c
        Entry::write(0x13b15848, 0x08080808), // 09e1de76
        Entry::write(0x13b15c4c, 0x08080808), // 09e1de80
        Entry::write(0x13b14410, 0x02020202), // 09e1de8a
        Entry::write(0x13b14814, 0x02020202), // 09e1de94
        Entry::write(0x13b14c18, 0x02020202), // 09e1de9e
        Entry::write(0x13b1501c, 0x02020202), // 09e1dea8
        Entry::write(0x13b15420, 0x02020202), // 09e1deb2
        Entry::write(0x13b15824, 0x02020202), // 09e1debc
        Entry::write(0x13b15c28, 0x02020202), // 09e1dec6
        Entry::write(0x13b14414, 0x02020202), // 09e1ded0
        Entry::write(0x13b14818, 0x02020202), // 09e1deda
        Entry::write(0x13b14c1c, 0x02020202), // 09e1dee4
        Entry::write(0x13b15020, 0x02020202), // 09e1deee
        Entry::write(0x13b15424, 0x02020202), // 09e1def8
        Entry::write(0x13b15828, 0x02020202), // 09e1df02
        Entry::write(0x13b15c2c, 0x02020202), // 09e1df0c
        Entry::write(0x13b14440, 0x02020202), // 09e1df16
        Entry::write(0x13b14844, 0x02020202), // 09e1df20
        Entry::write(0x13b14c48, 0x02020202), // 09e1df2a
        Entry::write(0x13b1504c, 0x02020202), // 09e1df34
        Entry::write(0x13b15450, 0x02020202), // 09e1df3e
        Entry::write(0x13b15854, 0x02020202), // 09e1df48
        Entry::write(0x13b15c58, 0x02020202), // 09e1df52
        Entry::write(0x13b14444, 0x02020202), // 09e1df5c
        Entry::write(0x13b14848, 0x02020202), // 09e1df66
        Entry::write(0x13b14c4c, 0x02020202), // 09e1df70
        Entry::write(0x13b15050, 0x02020202), // 09e1df7a
        Entry::write(0x13b15454, 0x02020202), // 09e1df84
        Entry::write(0x13b15858, 0x02020202), // 09e1df8e
        Entry::write(0x13b15c5c, 0x02020202), // 09e1df98
        Entry::write(0x15b00400, 0x08080808), // 09e1dfa2
        Entry::write(0x15b00800, 0x08080808), // 09e1dfac
        Entry::write(0x15b00c00, 0x08080808), // 09e1dfb6
        Entry::write(0x15b01000, 0x08080808), // 09e1dfc0
        Entry::write(0x15b00404, 0x08080808), // 09e1dfca
        Entry::write(0x15b00804, 0x08080808), // 09e1dfd4
        Entry::write(0x15b00c04, 0x08080808), // 09e1dfde
        Entry::write(0x15b01004, 0x08080808), // 09e1dfe8
        Entry::write(0x15b00408, 0x21212121), // 09e1dff2
        Entry::write(0x15b00808, 0x21212121), // 09e1dffc
        Entry::write(0x15b00c08, 0x21212121), // 09e1e006
        Entry::write(0x15b0040c, 0x21212121), // 09e1e010
        Entry::write(0x15b0080c, 0x21212121), // 09e1e01a
        Entry::write(0x15b00c0c, 0x21212121), // 09e1e024
        Entry::write(0x15b01008, 0x84218421), // 09e1e02e
        Entry::write(0x15b0100c, 0x84218421), // 09e1e038
        Entry::write(0x15b00430, 0x08080808), // 09e1e042
        Entry::write(0x15b00830, 0x08080808), // 09e1e04c
        Entry::write(0x15b00c30, 0x08080808), // 09e1e056
        Entry::write(0x15b01030, 0x08080808), // 09e1e060
        Entry::write(0x15b00434, 0x08080808), // 09e1e06a
        Entry::write(0x15b00834, 0x08080808), // 09e1e074
        Entry::write(0x15b00c34, 0x08080808), // 09e1e07e
        Entry::write(0x15b01034, 0x08080808), // 09e1e088
        Entry::write(0x15b00410, 0x02020202), // 09e1e092
        Entry::write(0x15b00810, 0x02020202), // 09e1e09c
        Entry::write(0x15b00c10, 0x02020202), // 09e1e0a6
        Entry::write(0x15b01010, 0x02020202), // 09e1e0b0
        Entry::write(0x15b00414, 0x02020202), // 09e1e0ba
        Entry::write(0x15b00814, 0x02020202), // 09e1e0c4
        Entry::write(0x15b00c14, 0x02020202), // 09e1e0ce
        Entry::write(0x15b01014, 0x02020202), // 09e1e0d8
        Entry::write(0x15b00440, 0x02020202), // 09e1e0e2
        Entry::write(0x15b00840, 0x02020202), // 09e1e0ec
        Entry::write(0x15b00c40, 0x02020202), // 09e1e0f6
        Entry::write(0x15b01040, 0x02020202), // 09e1e100
        Entry::write(0x15b00444, 0x02020202), // 09e1e10a
        Entry::write(0x15b00844, 0x02020202), // 09e1e114
        Entry::write(0x15b00c44, 0x02020202), // 09e1e11e
        Entry::write(0x15b01044, 0x02020202), // 09e1e128
        Entry::rmw(0x13b14044, 0x1f7f1f7f, 0x1030102f), // 09e1e132
        Entry::rmw(0x14300040, 0x001f0037, 0x00100000), // 09e1e140
        Entry::rmw(0x14300044, 0x001f0037, 0x00110001), // 09e1e14e
        Entry::rmw(0x14300048, 0x001f0037, 0x00120002), // 09e1e15c
        Entry::rmw(0x1430004c, 0x001f0037, 0x00130003), // 09e1e16a
        Entry::rmw(0x14300050, 0x001f0037, 0x00100004), // 09e1e178
        Entry::rmw(0x14300054, 0x001f0037, 0x00110005), // 09e1e186
        Entry::rmw(0x14300058, 0x001f0037, 0x00120006), // 09e1e194
        Entry::rmw(0x1430005c, 0x001f0037, 0x00130007), // 09e1e1a2
        Entry::rmw(0x14300060, 0x001f0037, 0x000c0027), // 09e1e1b0
        Entry::rmw(0x14300064, 0x001f0037, 0x000d0026), // 09e1e1be
        Entry::rmw(0x14300068, 0x001f0037, 0x000e0025), // 09e1e1cc
        Entry::rmw(0x1430006c, 0x001f0037, 0x000f0024), // 09e1e1da
        Entry::rmw(0x14300070, 0x001f0037, 0x000c0023), // 09e1e1e8
        Entry::rmw(0x14300074, 0x001f0037, 0x000d0022), // 09e1e1f6
        Entry::rmw(0x14300078, 0x001f0037, 0x000e0021), // 09e1e204
        Entry::rmw(0x1430007c, 0x001f0037, 0x000f0020), // 09e1e212
        Entry::rmw(0x14300090, 0x001f0037, 0x00080030), // 09e1e220
        Entry::rmw(0x14300094, 0x001f0037, 0x00090031), // 09e1e22e
        Entry::rmw(0x14300080, 0x001f0037, 0x000a0032), // 09e1e23c
        Entry::rmw(0x14300084, 0x001f0037, 0x000b0033), // 09e1e24a
        Entry::rmw(0x14300088, 0x001f0037, 0x00080034), // 09e1e258
        Entry::rmw(0x1430008c, 0x001f0037, 0x00090035), // 09e1e266
        Entry::rmw(0x13b10020, 0x00000003, 0x00000001), // 09e1e274
        Entry::rmw(0x13b10348, 0x00000001, 0x00000001), // 09e1e282
        Entry::rmw(0x15b00090, 0x00000001, 0x00000001), // 09e1e290
        Entry::rmw(0x13b00050, 0xffff0000, 0x14800000), // 09e1e29e
        Entry::rmw(0x13b10088, 0xffc00000, 0x00000000).when(Knob::IohcClockGating, Cmp::Eq, 1), // 09e1e2ac
        Entry::rmw(0x13b10088, 0xffc00000, 0xffc00000).when(Knob::IohcClockGating, Cmp::Eq, 0), // 09e1e2c3
        Entry::rmw(0x13b1008c, 0xffc00000, 0x00000000).when(Knob::IohcClockGating, Cmp::Eq, 1), // 09e1e2da
        Entry::rmw(0x13b1008c, 0xffc00000, 0xffc00000).when(Knob::IohcClockGating, Cmp::Eq, 0), // 09e1e2f1
        Entry::rmw(0x13b10090, 0xffc00000, 0x00000000).when(Knob::IohcClockGating, Cmp::Eq, 1), // 09e1e308
        Entry::rmw(0x13b10090, 0xffc00000, 0xffc00000).when(Knob::IohcClockGating, Cmp::Eq, 0), // 09e1e31f
        Entry::rmw(0x15b00000, 0xffc00000, 0x00000000).when(Knob::IohcClockGating, Cmp::Eq, 1), // 09e1e336
        Entry::rmw(0x15b00000, 0xffc00000, 0xffc00000).when(Knob::IohcClockGating, Cmp::Eq, 0), // 09e1e34d
        Entry::rmw(0x15b00004, 0xf0000000, 0x00000000).when(Knob::IohcClockGating, Cmp::Eq, 1), // 09e1e364
        Entry::rmw(0x15b00004, 0xf0000000, 0xf0000000).when(Knob::IohcClockGating, Cmp::Eq, 0), // 09e1e37b
        Entry::rmw(0x17500004, 0x00010001, 0x00010001).when(Knob::SstClockGating, Cmp::Eq, 1), // 09e1e392
        Entry::rmw(0x17500004, 0x00010001, 0x00000000).when(Knob::SstClockGating, Cmp::Eq, 0), // 09e1e3a9
        Entry::rmw(0x17500004, 0x0000ff00, 0x0000f000).when(Knob::SstClockGating, Cmp::Eq, 1), // 09e1e3c0
        Entry::rmw(0x17500404, 0x00000010, 0x00000010).when(Knob::SstClockGating, Cmp::Eq, 1), // 09e1e3d7
        Entry::rmw(0x17500404, 0x00000010, 0x00000000).when(Knob::SstClockGating, Cmp::Eq, 0), // 09e1e3ee
        Entry::rmw(0x0141e140, 0x000fffff, 0x00000000), // 09e1e405
        Entry::rmw(0x01403ba8, 0x00000001, 0x00000001).when(Knob::SyshubClockGating, Cmp::Eq, 1), // 09e1e413
        Entry::rmw(0x01811020, 0x00000001, 0x00000001).when(Knob::SyshubClockGating, Cmp::Eq, 1), // 09e1e42a
        Entry::rmw(0x01410020, 0x00000001, 0x00000001).when(Knob::SyshubClockGating, Cmp::Eq, 1), // 09e1e441
        Entry::rmw(0x01810020, 0x00000001, 0x00000001).when(Knob::SyshubClockGating, Cmp::Eq, 1), // 09e1e458
        Entry::rmw(0x1013a21c, 0x000003fe, 0x00000082), // 09e1e46f
        Entry::rmw(0x1053a21c, 0x000003fe, 0x00000082), // 09e1e47d
        Entry::rmw(0x1093a21c, 0x000003fe, 0x00000082), // 09e1e48b
        Entry::rmw(0x14300100, 0xe0000000, 0x00000000).when(Knob::IohcClockGating, Cmp::Eq, 1), // 09e1e499
        Entry::rmw(0x10135000, 0x000f0000, 0x00070000), // 09e1e4b0
        Entry::rmw(0x10135000, 0x00f00000, 0x00100000), // 09e1e4be
        Entry::rmw(0x10136000, 0x000f0000, 0x00070000), // 09e1e4cc
        Entry::rmw(0x10136000, 0x00f00000, 0x00100000), // 09e1e4da
        Entry::rmw(0x1013a124, 0xffffffff, 0x04040404), // 09e1e4e8
        Entry::rmw(0x1013a128, 0xffffffff, 0x04040404), // 09e1e4f6
        Entry::rmw(0x1053a124, 0xffffffff, 0x04040404), // 09e1e504
        Entry::rmw(0x1053a128, 0xffffffff, 0x04040404), // 09e1e512
        Entry::rmw(0x1093a124, 0xffffffff, 0x04040404), // 09e1e520
        Entry::rmw(0x1093a128, 0xffffffff, 0x04040404), // 09e1e52e
        Entry::rmw(0x01410008, 0x00010000, 0x00010000), // 09e1e53c
        Entry::rmw(0x01403b40, 0x00000200, 0x00000000), // 09e1e54a
        Entry::rmw(0x01803b40, 0x00000200, 0x00000000), // 09e1e558
        Entry::rmw(0x01403b44, 0x00000200, 0x00000200), // 09e1e566
        Entry::rmw(0x01803b44, 0x00000200, 0x00000200), // 09e1e574
        Entry::rmw(0x01403b48, 0x00000200, 0x00000000), // 09e1e582
        Entry::rmw(0x01803b48, 0x00000200, 0x00000000), // 09e1e590
        Entry::rmw(0x01803b4c, 0x00000200, 0x00000200), // 09e1e59e
        Entry::rmw(0x10134010, 0x00400000, 0x00400000), // 09e1e5ac
        Entry::rmw(0x10134210, 0x00400000, 0x00400000), // 09e1e5ba
        Entry::rmw(0x10134410, 0x00400000, 0x00400000), // 09e1e5c8
        Entry::rmw(0x10134610, 0x00400000, 0x00400000), // 09e1e5d6
        Entry::rmw(0x10134810, 0x00400000, 0x00400000), // 09e1e5e4
        Entry::rmw(0x10134a10, 0x00400000, 0x00400000), // 09e1e5f2
        Entry::rmw(0x10134c10, 0x00400000, 0x00400000), // 09e1e600
        Entry::rmw(0x10135010, 0x00400000, 0x00400000), // 09e1e60e
        Entry::rmw(0x10136010, 0x00400000, 0x00400000), // 09e1e61c
        Entry::rmw(0x1013400c, 0x00000001, 0x00000000), // 09e1e62a
        Entry::rmw(0x1013420c, 0x00000001, 0x00000000), // 09e1e638
        Entry::rmw(0x1013440c, 0x00000001, 0x00000000), // 09e1e646
        Entry::rmw(0x10131008, 0x00002000, 0x00000000), // 09e1e654
        Entry::rmw(0x10534010, 0x00400000, 0x00400000), // 09e1e662
        Entry::rmw(0x10534210, 0x00400000, 0x00400000), // 09e1e670
        Entry::rmw(0x10534410, 0x00400000, 0x00400000), // 09e1e67e
        Entry::rmw(0x10534610, 0x00400000, 0x00400000), // 09e1e68c
        Entry::rmw(0x10534810, 0x00400000, 0x00400000), // 09e1e69a
        Entry::rmw(0x10534a10, 0x00400000, 0x00400000), // 09e1e6a8
        Entry::rmw(0x10534c10, 0x00400000, 0x00400000), // 09e1e6b6
        Entry::rmw(0x10535010, 0x00400000, 0x00400000), // 09e1e6c4
        Entry::rmw(0x10536010, 0x00400000, 0x00400000), // 09e1e6d2
        Entry::rmw(0x1053400c, 0x00000001, 0x00000000), // 09e1e6e0
        Entry::rmw(0x1053420c, 0x00000001, 0x00000000), // 09e1e6ee
        Entry::rmw(0x1053440c, 0x00000001, 0x00000000), // 09e1e6fc
        Entry::rmw(0x1053460c, 0x00000001, 0x00000000), // 09e1e70a
        Entry::rmw(0x1053480c, 0x00000001, 0x00000000), // 09e1e718
        Entry::rmw(0x10531008, 0x00002000, 0x00000000), // 09e1e726
        Entry::rmw(0x1053500c, 0x00000001, 0x00000000), // 09e1e734
        Entry::rmw(0x10531208, 0x00002000, 0x00000000), // 09e1e742
        Entry::rmw(0x1053600c, 0x00000001, 0x00000000), // 09e1e750
        Entry::rmw(0x10531408, 0x00002000, 0x00000000), // 09e1e75e
        Entry::rmw(0x10934010, 0x00400000, 0x00400000), // 09e1e76c
        Entry::rmw(0x10934210, 0x00400000, 0x00400000), // 09e1e77a
        Entry::rmw(0x10934410, 0x00400000, 0x00400000), // 09e1e788
        Entry::rmw(0x10934610, 0x00400000, 0x00400000), // 09e1e796
        Entry::rmw(0x10934810, 0x00400000, 0x00400000), // 09e1e7a4
        Entry::rmw(0x10934a10, 0x00400000, 0x00400000), // 09e1e7b2
        Entry::rmw(0x10934c10, 0x00400000, 0x00400000), // 09e1e7c0
        Entry::rmw(0x10935010, 0x00400000, 0x00400000), // 09e1e7ce
        Entry::rmw(0x10936010, 0x00400000, 0x00400000), // 09e1e7dc
        Entry::rmw(0x13b3c004, 0x00040000, 0x00040000), // 09e1e7ea
        Entry::rmw(0x13b38004, 0x00040000, 0x00040000), // 09e1e7f8
        Entry::rmw(0x13b39004, 0x00040000, 0x00040000), // 09e1e806
        Entry::rmw(0x13b39404, 0x00040000, 0x00040000), // 09e1e814
        Entry::rmw(0x13b39804, 0x00040000, 0x00040000), // 09e1e822
        Entry::rmw(0x1093400c, 0x00000001, 0x00000000), // 09e1e830
        Entry::rmw(0x1093420c, 0x00000001, 0x00000000), // 09e1e83e
        Entry::rmw(0x1093440c, 0x00000001, 0x00000000), // 09e1e84c
        Entry::rmw(0x1013a220, 0x00000001, 0x00000001), // 09e1e85a
        Entry::rmw(0x1053a220, 0x00000001, 0x00000001), // 09e1e868
        Entry::rmw(0x1093a220, 0x00000001, 0x00000001), // 09e1e876
        Entry::rmw(0x10131804, 0x00000010, 0x00000010), // 09e1e884
        Entry::rmw(0x10531804, 0x00000010, 0x00000010), // 09e1e892
        Entry::rmw(0x10931804, 0x00000010, 0x00000010), // 09e1e8a0
        Entry::rmw(0x01410000, 0x80000000, 0x80000000), // 09e1e8ae
        Entry::rmw(0x01810000, 0x80000000, 0x80000000), // 09e1e8bc
        Entry::rmw(0x01811000, 0x80000000, 0x80000000), // 09e1e8ca
        Entry::rmw(0x11180070, 0xe0000000, 0xe0000000).when(Knob::PcieCoreFeatureA, Cmp::Eq, 1), // 09e1e8d8
        Entry::rmw(0x11180074, 0x80000000, 0x00004000).when(Knob::PcieCoreFeatureA, Cmp::Eq, 1), // 09e1e8ef
        Entry::rmw(0x11580070, 0xe0000000, 0xe0000000).when(Knob::PcieCoreFeatureA, Cmp::Eq, 1), // 09e1e906
        Entry::rmw(0x11580074, 0x80000000, 0x00004000).when(Knob::PcieCoreFeatureA, Cmp::Eq, 1), // 09e1e91d
        Entry::rmw(0x11180070, 0xe0000000, 0x00000000).when(Knob::PcieCoreFeatureA, Cmp::Eq, 0), // 09e1e934
        Entry::rmw(0x11180074, 0x80000000, 0x00000000).when(Knob::PcieCoreFeatureA, Cmp::Eq, 0), // 09e1e94b
        Entry::rmw(0x11580070, 0xe0000000, 0x00000000).when(Knob::PcieCoreFeatureA, Cmp::Eq, 0), // 09e1e962
        Entry::rmw(0x11580074, 0x80000000, 0x00000000).when(Knob::PcieCoreFeatureA, Cmp::Eq, 0), // 09e1e979
        Entry::rmw(0x11180070, 0x00d00000, 0x00d00000).when(Knob::PcieCoreFeatureB, Cmp::Eq, 1), // 09e1e990
        Entry::rmw(0x11180074, 0x00800000, 0x00002000).when(Knob::PcieCoreFeatureB, Cmp::Eq, 1), // 09e1e9a7
        Entry::rmw(0x11580070, 0x00d00000, 0x00d00000).when(Knob::PcieCoreFeatureB, Cmp::Eq, 1), // 09e1e9be
        Entry::rmw(0x11580074, 0x00800000, 0x00002000).when(Knob::PcieCoreFeatureB, Cmp::Eq, 1), // 09e1e9d5
        Entry::rmw(0x11180070, 0x00d00000, 0x00000000).when(Knob::PcieCoreFeatureB, Cmp::Eq, 0), // 09e1e9ec
        Entry::rmw(0x11180074, 0x00800000, 0x00000000).when(Knob::PcieCoreFeatureB, Cmp::Eq, 0), // 09e1ea03
        Entry::rmw(0x11580070, 0x00d00000, 0x00000000).when(Knob::PcieCoreFeatureB, Cmp::Eq, 0), // 09e1ea1a
        Entry::rmw(0x11580074, 0x00800000, 0x00000000).when(Knob::PcieCoreFeatureB, Cmp::Eq, 0), // 09e1ea31
        Entry::rmw(0x1013100c, 0x00000080, 0x00000080), // 09e1ea48
        Entry::rmw(0x1053100c, 0x00000080, 0x00000080), // 09e1ea56
        Entry::rmw(0x1093100c, 0x00000080, 0x00000080), // 09e1ea64
        Entry::rmw(0x1013120c, 0x00000080, 0x00000080), // 09e1ea72
        Entry::rmw(0x1053120c, 0x00000080, 0x00000080), // 09e1ea80
        Entry::rmw(0x1093120c, 0x00000080, 0x00000080), // 09e1ea8e
        Entry::rmw(0x1013140c, 0x00000080, 0x00000080), // 09e1ea9c
        Entry::rmw(0x1053140c, 0x00000080, 0x00000080), // 09e1eaaa
        Entry::rmw(0x1093140c, 0x00000080, 0x00000080), // 09e1eab8
        Entry::rmw(0x13b20814, 0x00000019, 0x00000019), // 09e1eac6
        Entry::rmw(0x17500018, 0x00000020, 0x00000020), // 09e1ead4
        Entry::rmw(0x17400018, 0x00000020, 0x00000020), // 09e1eae2
        Entry::rmw(0x1013421c, 0x00700000, 0x00500000).when(Knob::NbifTph, Cmp::Eq, 1), // 09e1eaf0
        Entry::rmw(0x1053421c, 0x00700000, 0x00500000).when(Knob::NbifTph, Cmp::Eq, 1), // 09e1eb07
        Entry::rmw(0x1093421c, 0x00700000, 0x00500000).when(Knob::NbifTph, Cmp::Eq, 1), // 09e1eb1e
        Entry::rmw(0x1013441c, 0x00700000, 0x00500000).when(Knob::NbifTph, Cmp::Eq, 1), // 09e1eb35
        Entry::rmw(0x1053441c, 0x00700000, 0x00500000).when(Knob::NbifTph, Cmp::Eq, 1), // 09e1eb4c
        Entry::rmw(0x1093441c, 0x00700000, 0x00500000).when(Knob::NbifTph, Cmp::Eq, 1), // 09e1eb63
        Entry::rmw(0x1013461c, 0x00700000, 0x00500000).when(Knob::NbifTph, Cmp::Eq, 1), // 09e1eb7a
        Entry::rmw(0x1053461c, 0x00700000, 0x00500000).when(Knob::NbifTph, Cmp::Eq, 1), // 09e1eb91
        Entry::rmw(0x1093461c, 0x00700000, 0x00500000).when(Knob::NbifTph, Cmp::Eq, 1), // 09e1eba8
        Entry::rmw(0x1013481c, 0x00700000, 0x00500000).when(Knob::NbifTph, Cmp::Eq, 1), // 09e1ebbf
        Entry::rmw(0x1053481c, 0x00700000, 0x00500000).when(Knob::NbifTph, Cmp::Eq, 1), // 09e1ebd6
        Entry::rmw(0x1093481c, 0x00700000, 0x00500000).when(Knob::NbifTph, Cmp::Eq, 1), // 09e1ebed
        Entry::rmw(0x10131018, 0x00030000, 0x00010000).when(Knob::NbifTph, Cmp::Eq, 1), // 09e1ec04
        Entry::rmw(0x10531018, 0x00030000, 0x00010000).when(Knob::NbifTph, Cmp::Eq, 1), // 09e1ec1b
        Entry::rmw(0x10931018, 0x00030000, 0x00010000).when(Knob::NbifTph, Cmp::Eq, 1), // 09e1ec32
        Entry::rmw(0x1013501c, 0x00700000, 0x00500000).when(Knob::NbifTph, Cmp::Eq, 1), // 09e1ec49
        Entry::rmw(0x1053501c, 0x00700000, 0x00500000).when(Knob::NbifTph, Cmp::Eq, 1), // 09e1ec60
        Entry::rmw(0x1093501c, 0x00700000, 0x00500000).when(Knob::NbifTph, Cmp::Eq, 1), // 09e1ec77
        Entry::rmw(0x10131218, 0x00030000, 0x00010000).when(Knob::NbifTph, Cmp::Eq, 1), // 09e1ec8e
        Entry::rmw(0x10531218, 0x00030000, 0x00010000).when(Knob::NbifTph, Cmp::Eq, 1), // 09e1eca5
        Entry::rmw(0x10931218, 0x00030000, 0x00010000).when(Knob::NbifTph, Cmp::Eq, 1), // 09e1ecbc
        Entry::rmw(0x1013601c, 0x00700000, 0x00500000).when(Knob::NbifTph, Cmp::Eq, 1), // 09e1ecd3
        Entry::rmw(0x1053601c, 0x00700000, 0x00500000).when(Knob::NbifTph, Cmp::Eq, 1), // 09e1ecea
        Entry::rmw(0x1093601c, 0x00700000, 0x00500000).when(Knob::NbifTph, Cmp::Eq, 1), // 09e1ed01
        Entry::rmw(0x10131418, 0x00030000, 0x00010000).when(Knob::NbifTph, Cmp::Eq, 1), // 09e1ed18
        Entry::rmw(0x10531418, 0x00030000, 0x00010000).when(Knob::NbifTph, Cmp::Eq, 1), // 09e1ed2f
        Entry::rmw(0x10931418, 0x00030000, 0x00010000).when(Knob::NbifTph, Cmp::Eq, 1), // 09e1ed46
    ];

    /// AmdNbioBaseSspPei (a67a75d2-ccce-49c1-1bcd-61c310527e89), MSI table VA 0x09e1daa0.
    pub static SDPMUX: &[Entry] = &[
        Entry::write(0x04400400, 0x08080808).sdpmux(), // 09e1daa0
        Entry::write(0x04400800, 0x08080808).sdpmux(), // 09e1daaa
        Entry::write(0x04400c00, 0x08080808).sdpmux(), // 09e1dab4
        Entry::write(0x04401000, 0x08080808).sdpmux(), // 09e1dabe
        Entry::write(0x04401400, 0x08080808).sdpmux(), // 09e1dac8
        Entry::write(0x04400404, 0x08080808).sdpmux(), // 09e1dad2
        Entry::write(0x04400804, 0x08080808).sdpmux(), // 09e1dadc
        Entry::write(0x04400c04, 0x08080808).sdpmux(), // 09e1dae6
        Entry::write(0x04401004, 0x08080808).sdpmux(), // 09e1daf0
        Entry::write(0x04401404, 0x08080808).sdpmux(), // 09e1dafa
        Entry::write(0x04400408, 0x21212121).sdpmux(), // 09e1db04
        Entry::write(0x04400808, 0x21212121).sdpmux(), // 09e1db0e
        Entry::write(0x04400c08, 0x21212121).sdpmux(), // 09e1db18
        Entry::write(0x04401008, 0x21212121).sdpmux(), // 09e1db22
        Entry::write(0x04401408, 0x21212121).sdpmux(), // 09e1db2c
        Entry::write(0x0440040c, 0x21212121).sdpmux(), // 09e1db36
        Entry::write(0x0440080c, 0x21212121).sdpmux(), // 09e1db40
        Entry::write(0x04400c0c, 0x21212121).sdpmux(), // 09e1db4a
        Entry::write(0x0440100c, 0x21212121).sdpmux(), // 09e1db54
        Entry::write(0x0440140c, 0x21212121).sdpmux(), // 09e1db5e
        Entry::write(0x04400430, 0x08080808).sdpmux(), // 09e1db68
        Entry::write(0x04400830, 0x08080808).sdpmux(), // 09e1db72
        Entry::write(0x04400c30, 0x08080808).sdpmux(), // 09e1db7c
        Entry::write(0x04401030, 0x08080808).sdpmux(), // 09e1db86
        Entry::write(0x04401430, 0x08080808).sdpmux(), // 09e1db90
        Entry::write(0x04400434, 0x08080808).sdpmux(), // 09e1db9a
        Entry::write(0x04400834, 0x08080808).sdpmux(), // 09e1dba4
        Entry::write(0x04400c34, 0x08080808).sdpmux(), // 09e1dbae
        Entry::write(0x04401034, 0x08080808).sdpmux(), // 09e1dbb8
        Entry::write(0x04401434, 0x08080808).sdpmux(), // 09e1dbc2
        Entry::write(0x04400410, 0x02020202).sdpmux(), // 09e1dbcc
        Entry::write(0x04400810, 0x02020202).sdpmux(), // 09e1dbd6
        Entry::write(0x04400c10, 0x02020202).sdpmux(), // 09e1dbe0
        Entry::write(0x04401010, 0x02020202).sdpmux(), // 09e1dbea
        Entry::write(0x04401410, 0x02020202).sdpmux(), // 09e1dbf4
        Entry::write(0x04400414, 0x02020202).sdpmux(), // 09e1dbfe
        Entry::write(0x04400814, 0x02020202).sdpmux(), // 09e1dc08
        Entry::write(0x04400c14, 0x02020202).sdpmux(), // 09e1dc12
        Entry::write(0x04401014, 0x02020202).sdpmux(), // 09e1dc1c
        Entry::write(0x04401414, 0x02020202).sdpmux(), // 09e1dc26
        Entry::write(0x04400440, 0x02020202).sdpmux(), // 09e1dc30
        Entry::write(0x04400840, 0x02020202).sdpmux(), // 09e1dc3a
        Entry::write(0x04400c40, 0x02020202).sdpmux(), // 09e1dc44
        Entry::write(0x04401040, 0x02020202).sdpmux(), // 09e1dc4e
        Entry::write(0x04401440, 0x02020202).sdpmux(), // 09e1dc58
        Entry::write(0x04400444, 0x02020202).sdpmux(), // 09e1dc62
        Entry::write(0x04400844, 0x02020202).sdpmux(), // 09e1dc6c
        Entry::write(0x04400c44, 0x02020202).sdpmux(), // 09e1dc76
        Entry::write(0x04401044, 0x02020202).sdpmux(), // 09e1dc80
        Entry::write(0x04401444, 0x02020202).sdpmux(), // 09e1dc8a
        Entry::write(0x13b14884, 0x00000040).sdpmux(), // 09e1dc94
        Entry::write(0x13b14c88, 0x00000040).sdpmux(), // 09e1dc9e
        Entry::write(0x13b1508c, 0x00000040).sdpmux(), // 09e1dca8
        Entry::write(0x13b15490, 0x00000040).sdpmux(), // 09e1dcb2
        Entry::write(0x13b14480, 0x00000040).sdpmux(), // 09e1dcbc
    ];

    /// AmdNbioIOMMUSSPPei (fd022ae6-cf36-42f8-e360-2309237257b9), MSI table VA 0x09e06774.
    pub static IOMMU: &[Entry] = &[
        Entry::rmw(0x13f0007c, 0x00000007, 0x00000000), // 09e06774
        Entry::rmw(0x13f00050, 0x00400000, 0x00000000), // 09e06782
        Entry::rmw(0x147000c8, 0x00000005, 0x00000005), // 09e06790
        Entry::rmw(0x14b000c8, 0x00000005, 0x00000005), // 09e0679e
        Entry::rmw(0x14f000c8, 0x00000005, 0x00000005), // 09e067ac
        Entry::rmw(0x153000c8, 0x00000005, 0x00000005), // 09e067ba
        Entry::rmw(0x1470001c, 0x00021040, 0x00021040), // 09e067c8
        Entry::rmw(0x14b0001c, 0x00021040, 0x00021040), // 09e067d6
        Entry::rmw(0x14f0001c, 0x00021040, 0x00021040), // 09e067e4
        Entry::rmw(0x1530001c, 0x00021040, 0x00021040), // 09e067f2
        Entry::rmw(0x1470009c, 0x00000006, 0x00000006), // 09e06800
        Entry::rmw(0x14b0009c, 0x00000006, 0x00000006), // 09e0680e
        Entry::rmw(0x14f0009c, 0x00000006, 0x00000006), // 09e0681c
        Entry::rmw(0x1530009c, 0x00000006, 0x00000006), // 09e0682a
        Entry::rmw(0x14700038, 0x1f000000, 0x19000000), // 09e06838
        Entry::rmw(0x14b00038, 0x1f000000, 0x19000000), // 09e06846
        Entry::rmw(0x14f00038, 0x1f000000, 0x19000000), // 09e06854
        Entry::rmw(0x15300038, 0x1f000000, 0x19000000), // 09e06862
        Entry::rmw(0x147000d4, 0x00000001, 0x00000001), // 09e06870
        Entry::rmw(0x14b000d4, 0x00000001, 0x00000001), // 09e0687e
        Entry::rmw(0x14f000d4, 0x00000001, 0x00000001), // 09e0688c
        Entry::rmw(0x153000d4, 0x00000001, 0x00000001), // 09e0689a
        Entry::rmw(0x13f01200, 0x00000001, 0x00000001), // 09e068a8
        Entry::rmw(0x157000c0, 0x00000001, 0x00000001), // 09e068b6
        Entry::rmw(0x157000d0, 0x00007f7f, 0x00004949), // 09e068c4
        Entry::rmw(0x13f01250, 0x00007f7f, 0x00004949), // 09e068d2
        Entry::rmw(0x13f01130, 0x0007f000, 0x00049000), // 09e068e0
        Entry::rmw(0x13f0111c, 0x00000007, 0x00000007), // 09e068ee
        Entry::rmw(0x13f01158, 0x00000006, 0x00000002), // 09e068fc
        Entry::rmw(0x13f0114c, 0x00000001, 0x00000000), // 09e0690a
        Entry::rmw(0x15700088, 0x00000001, 0x00000000), // 09e06918
        Entry::rmw(0x13f01150, 0x02007140, 0x02007140), // 09e06926
        Entry::rmw(0x1470001c, 0x70000000, 0x70000000), // 09e06934
        Entry::rmw(0x14b0001c, 0x70000000, 0x70000000), // 09e06942
        Entry::rmw(0x1530001c, 0x70000000, 0x70000000), // 09e06950
        Entry::rmw(0x14f0001c, 0x70000000, 0x70000000), // 09e0695e
        Entry::rmw(0x157000cc, 0x00000007, 0x00000000).when(Knob::IommuL2ClockGating, Cmp::Eq, 1), // 09e0696c
        Entry::rmw(0x157000cc, 0x00000007, 0x00000007).when(Knob::IommuL2ClockGating, Cmp::Eq, 0), // 09e06983
        Entry::rmw(0x13f01240, 0x0000000f, 0x00000000).when(Knob::IommuL2ClockGating, Cmp::Eq, 1), // 09e0699a
        Entry::rmw(0x13f01240, 0x0000000f, 0x0000000f).when(Knob::IommuL2ClockGating, Cmp::Eq, 0), // 09e069b1
        Entry::rmw(0x153000cc, 0x807fff70, 0x80107f70).when(Knob::IommuL1ClockGating, Cmp::Eq, 1), // 09e069c8
        Entry::rmw(0x153000cc, 0x80007f70, 0x00000000).when(Knob::IommuL1ClockGating, Cmp::Eq, 0), // 09e069df
        Entry::rmw(0x14f000cc, 0x807fff70, 0x80107f70).when(Knob::IommuL1ClockGating, Cmp::Eq, 1), // 09e069f6
        Entry::rmw(0x14f000cc, 0x80007f70, 0x00000000).when(Knob::IommuL1ClockGating, Cmp::Eq, 0), // 09e06a0d
        Entry::rmw(0x147000cc, 0x807fff70, 0x80107f70).when(Knob::IommuL1ClockGating, Cmp::Eq, 1), // 09e06a24
        Entry::rmw(0x147000cc, 0x80007f70, 0x00000000).when(Knob::IommuL1ClockGating, Cmp::Eq, 0), // 09e06a3b
        Entry::rmw(0x14b000cc, 0x807fff70, 0x80107f70).when(Knob::IommuL1ClockGating, Cmp::Eq, 1), // 09e06a52
        Entry::rmw(0x14b000cc, 0x80007f70, 0x00000000).when(Knob::IommuL1ClockGating, Cmp::Eq, 0), // 09e06a69
        Entry::rmw(0x13b10034, 0x00000001, 0x00000000).when(Knob::IommuEnable, Cmp::Eq, 0), // 09e06a80
        Entry::rmw(0x153000dc, 0x00000020, 0x00000020).when(Knob::IommuXtGa, Cmp::Ne, 1), // 09e06a97
    ];

}
