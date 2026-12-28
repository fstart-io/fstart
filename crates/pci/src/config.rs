//! Standard PCI configuration-space constants and bitfields.

use tock_registers::register_bitfields;

/// Vendor ID register (16-bit, offset 0x00). Returns 0xFFFF when absent.
pub const PCI_VENDOR_ID: u16 = 0x00;
/// Device ID register (16-bit, offset 0x02).
pub const PCI_DEVICE_ID: u16 = 0x02;
/// Command register (16-bit, offset 0x04).
pub const PCI_COMMAND: u16 = 0x04;
/// Status register (16-bit, offset 0x06). Contains write-1-to-clear bits.
pub const PCI_STATUS: u16 = 0x06;
/// Revision ID + Class Code (32-bit, offset 0x08).
pub const PCI_CLASS_REVISION: u16 = 0x08;
/// Header Type (8-bit, offset 0x0E). Bit 7 = multi-function.
pub const PCI_HEADER_TYPE: u16 = 0x0E;
/// Capabilities pointer in Type 0/1 headers (8-bit, offset 0x34).
pub const PCI_CAPABILITIES_PTR: u16 = 0x34;

/// Base Address Register 0 (offset 0x10).
pub const PCI_BAR0: u16 = 0x10;
/// Base Address Register 1 (offset 0x14).
pub const PCI_BAR1: u16 = 0x14;
/// Base Address Register 2 (offset 0x18).
pub const PCI_BAR2: u16 = 0x18;
/// Base Address Register 3 (offset 0x1C).
pub const PCI_BAR3: u16 = 0x1C;
/// Base Address Register 4 (offset 0x20).
pub const PCI_BAR4: u16 = 0x20;
/// Base Address Register 5 (offset 0x24).
pub const PCI_BAR5: u16 = 0x24;
/// Interrupt Line (offset 0x3C).
pub const PCI_INTERRUPT_LINE: u16 = 0x3C;
/// Interrupt Pin (offset 0x3D).
pub const PCI_INTERRUPT_PIN: u16 = 0x3D;

/// Primary Bus Number (offset 0x18, type 1 header).
pub const PCI_PRIMARY_BUS: u16 = 0x18;
/// Secondary Bus Number (offset 0x19, type 1 header).
pub const PCI_SECONDARY_BUS: u16 = 0x19;
/// Subordinate Bus Number (offset 0x1A, type 1 header).
pub const PCI_SUBORDINATE_BUS: u16 = 0x1A;
/// I/O Base (offset 0x1C, type 1 header).
pub const PCI_IO_BASE: u16 = 0x1C;
/// Secondary Status (16-bit, offset 0x1E, type 1 header). Its error bits are
/// write-1-to-clear.
pub const PCI_SECONDARY_STATUS: u16 = 0x1E;
/// Memory Base (offset 0x20, type 1 header).
pub const PCI_MEMORY_BASE: u16 = 0x20;
/// Prefetchable Memory Base (offset 0x24, type 1 header).
pub const PCI_PREF_MEMORY_BASE: u16 = 0x24;
/// Prefetchable Base Upper 32 bits (offset 0x28, type 1 header).
pub const PCI_PREF_BASE_UPPER32: u16 = 0x28;
/// Prefetchable Limit Upper 32 bits (offset 0x2C, type 1 header).
pub const PCI_PREF_LIMIT_UPPER32: u16 = 0x2C;
/// Bridge Control (16-bit, offset 0x3E, type 1 header).
pub const PCI_BRIDGE_CONTROL: u16 = 0x3E;
/// Secondary Bus Reset, in the low byte of Bridge Control: a byte access
/// keeps clear of the write-1-to-clear bit in the high byte.
pub const PCI_BRIDGE_CTL_BUS_RESET: u8 = 1 << 6;

/// Capability ID: PCI Power Management.
pub const PCI_CAP_ID_PM: u8 = 0x01;
/// Power Management Control/Status (16-bit, Power Management capability + 0x04).
pub const PCI_PM_CTRL: u16 = 0x04;
/// Capability ID: Subsystem Vendor ID of a bridge.
pub const PCI_CAP_ID_SSVID: u8 = 0x0D;
/// Capability ID: PCI Express.
pub const PCI_CAP_ID_PCIE: u8 = 0x10;
/// Extended capability ID: Advanced Error Reporting.
pub const PCI_EXT_CAP_ID_AER: u16 = 0x0001;
/// Extended capability ID: Access Control Services.
pub const PCI_EXT_CAP_ID_ACS: u16 = 0x000D;
/// Extended capability ID: Alternative Routing-ID Interpretation.
pub const PCI_EXT_CAP_ID_ARI: u16 = 0x000E;
/// Extended capability ID: SR-IOV (PCIe Base Spec §9.3.3).
pub const PCI_EXT_CAP_ID_SRIOV: u16 = 0x0010;
/// Extended capability ID: Latency Tolerance Reporting.
pub const PCI_EXT_CAP_ID_LTR: u16 = 0x0018;
/// Extended capability ID: L1 PM Substates.
pub const PCI_EXT_CAP_ID_L1SS: u16 = 0x001E;

/// PCI Express Capabilities (16-bit, PCI Express capability + 0x02).
pub const PCI_EXP_FLAGS: u16 = 0x02;
/// Device Capabilities (32-bit, PCI Express capability + 0x04).
pub const PCI_EXP_DEVCAP: u16 = 0x04;
/// Device Control (16-bit, PCI Express capability + 0x08).
pub const PCI_EXP_DEVCTL: u16 = 0x08;
/// Device Status (16-bit, PCI Express capability + 0x0A). Its error bits are
/// write-1-to-clear.
pub const PCI_EXP_DEVSTA: u16 = 0x0A;
/// Link Capabilities (32-bit, PCI Express capability + 0x0C).
pub const PCI_EXP_LNKCAP: u16 = 0x0C;
/// Link Control (16-bit, PCI Express capability + 0x10).
pub const PCI_EXP_LNKCTL: u16 = 0x10;
/// Link Status (16-bit, PCI Express capability + 0x12).
pub const PCI_EXP_LNKSTA: u16 = 0x12;
/// Slot Capabilities (32-bit, PCI Express capability + 0x14).
pub const PCI_EXP_SLTCAP: u16 = 0x14;
/// Slot Status (16-bit, PCI Express capability + 0x1A).
pub const PCI_EXP_SLTSTA: u16 = 0x1A;
/// Device Capabilities 2 (32-bit, PCI Express capability + 0x24).
pub const PCI_EXP_DEVCAP2: u16 = 0x24;
/// Device Control 2 (16-bit, PCI Express capability + 0x28).
pub const PCI_EXP_DEVCTL2: u16 = 0x28;

/// Uncorrectable Error Status (32-bit, AER capability + 0x04). Its bits
/// are write-1-to-clear.
pub const PCI_AER_UNCORRECTABLE_STATUS: u16 = 0x04;
/// Correctable Error Status (32-bit, AER capability + 0x10). Its bits are
/// write-1-to-clear.
pub const PCI_AER_CORRECTABLE_STATUS: u16 = 0x10;
/// Root Error Status (32-bit, AER capability + 0x30), of Root Ports and
/// Root Complex Event Collectors. Its status bits are write-1-to-clear.
pub const PCI_AER_ROOT_STATUS: u16 = 0x30;

/// ACS Capability (16-bit, ACS capability + 0x04).
pub const PCI_ACS_CAPABILITY: u16 = 0x04;
/// ACS Control (16-bit, ACS capability + 0x06).
pub const PCI_ACS_CONTROL: u16 = 0x06;

/// Max Snoop Latency and Max No-Snoop Latency, a word each (32-bit, LTR
/// capability + 0x04).
pub const PCI_LTR_MAX_SNOOP: u16 = 0x04;

/// L1 PM Substates Capabilities (32-bit, L1 PM Substates capability + 0x04).
pub const PCI_L1SS_CAP: u16 = 0x04;
/// L1 PM Substates Control 1 (32-bit, L1 PM Substates capability + 0x08).
pub const PCI_L1SS_CTL1: u16 = 0x08;
/// L1 PM Substates Control 2 (32-bit, L1 PM Substates capability + 0x0C).
pub const PCI_L1SS_CTL2: u16 = 0x0C;

/// Header type 0: an endpoint.
pub const PCI_HEADER_TYPE_ENDPOINT: u8 = 0x00;
/// Type 1 (PCI-to-PCI bridge).
pub const PCI_HEADER_TYPE_BRIDGE: u8 = 0x01;
/// Type 2 (PCI-to-CardBus bridge).
pub const PCI_HEADER_TYPE_CARDBUS: u8 = 0x02;
/// Multi-function device flag (bit 7 of header type).
pub const PCI_HEADER_TYPE_MULTI_FUNC: u8 = 0x80;

/// Value read from PCI_VENDOR_ID when no device is present.
pub const PCI_VENDOR_INVALID: u32 = 0xFFFF_FFFF;
/// Vendor ID returned when PCIe Configuration Request Retry Status (CRS)
/// Software Visibility is enabled and the endpoint is not yet ready (PCIe Base
/// Spec §2.3.1).
pub const PCI_VENDOR_CRS: u16 = 0x0001;

/// Returns `true` when `vendor_device` indicates a PCIe CRS retry response
/// (Vendor ID `0x0001`, typically `0xFFFF_0001`).
pub const fn is_crs_vendor_device(vendor_device: u32) -> bool {
    (vendor_device as u16) == PCI_VENDOR_CRS
}

/// I/O Space Enable (bit 0).
pub const PCI_CMD_IO: u16 = 0x0001;
/// Memory Space Enable (bit 1).
pub const PCI_CMD_MEMORY: u16 = 0x0002;
/// Bus Master Enable (bit 2).
pub const PCI_CMD_BUS_MASTER: u16 = 0x0004;

register_bitfields! [u32,
    /// Memory BAR low dword (32 bits, type-0 offsets 0x10..0x24).
    /// Reading attributes never performs destructive BAR sizing.
    pub PCI_MEMORY_BAR [
        IO_SPACE OFFSET(0) NUMBITS(1) [],
        TYPE OFFSET(1) NUMBITS(2) [],
        PREFETCHABLE OFFSET(3) NUMBITS(1) [],
        ADDRESS OFFSET(4) NUMBITS(28) []
    ],
    /// Type-1 bus routing dword at18h. Preserve the secondary latency byte.
    pub PCI_BRIDGE_BUSES [
        PRIMARY OFFSET(0) NUMBITS(8) [],
        SECONDARY OFFSET(8) NUMBITS(8) [],
        SUBORDINATE OFFSET(16) NUMBITS(8) []
    ],
    /// Device Capabilities dword at PCI Express capability+04h.
    pub PCI_EXPRESS_DEVICE_CAPABILITIES [
        /// Largest payload the function supports, 128 bytes << value.
        MAX_PAYLOAD_SIZE OFFSET(0) NUMBITS(3) []
    ],
    /// Link Capabilities dword at PCI Express capability+0Ch.
    pub PCI_EXPRESS_LINK_CAPABILITIES [
        SPEED OFFSET(0) NUMBITS(4) [],
        WIDTH OFFSET(4) NUMBITS(6) [],
        /// Bit 0 is L0s, bit 1 is L1.
        ASPM_SUPPORT OFFSET(10) NUMBITS(2) [
            Neither = 0,
            L0s = 1,
            L1 = 2,
            L0sL1 = 3
        ],
        /// Link Status reports Data Link Layer Link Active.
        DLL_ACTIVE_REPORTING OFFSET(20) NUMBITS(1) []
    ],
    /// Slot Capabilities dword at PCI Express capability+14h.
    pub PCI_EXPRESS_SLOT_CAPABILITIES [
        HOT_PLUG_SURPRISE OFFSET(5) NUMBITS(1) [],
        HOT_PLUG_CAPABLE OFFSET(6) NUMBITS(1) [],
        POWER_LIMIT_VALUE OFFSET(7) NUMBITS(8) []
    ],
    /// Device Capabilities 2 dword at PCI Express capability+24h.
    pub PCI_EXPRESS_DEVICE_CAPABILITIES_2 [
        ARI_FORWARDING OFFSET(5) NUMBITS(1) [],
        LTR OFFSET(11) NUMBITS(1) []
    ],
    /// Max Snoop Latency and Max No-Snoop Latency, the dword at LTR
    /// capability+04h: each a value in units of 32^scale ns.
    pub PCI_LTR_MAX_LATENCIES [
        SNOOP_VALUE OFFSET(0) NUMBITS(10) [],
        SNOOP_SCALE OFFSET(10) NUMBITS(3) [],
        NO_SNOOP_VALUE OFFSET(16) NUMBITS(10) [],
        NO_SNOOP_SCALE OFFSET(26) NUMBITS(3) []
    ],
    /// L1 PM Substates Capabilities dword at L1 PM Substates capability+04h.
    pub PCI_L1SS_CAPABILITIES [
        PCIPM_L1_2 OFFSET(0) NUMBITS(1) [],
        PCIPM_L1_1 OFFSET(1) NUMBITS(1) [],
        ASPM_L1_2 OFFSET(2) NUMBITS(1) [],
        ASPM_L1_1 OFFSET(3) NUMBITS(1) [],
        /// The port has L1 PM Substates at all.
        SUPPORTED OFFSET(4) NUMBITS(1) [],
        /// Time the port needs to restore common mode, in microseconds.
        CM_RESTORE_TIME OFFSET(8) NUMBITS(8) [],
        /// Unit of `T_POWER_ON_VALUE`.
        T_POWER_ON_SCALE OFFSET(16) NUMBITS(2) [
            Us2 = 0,
            Us10 = 1,
            Us100 = 2
        ],
        T_POWER_ON_VALUE OFFSET(19) NUMBITS(5) []
    ],
    /// L1 PM Substates Control 1 dword at L1 PM Substates capability+08h.
    pub PCI_L1SS_CONTROL_1 [
        /// The four enables below: a bit enables the substate the same
        /// Capabilities bit offers.
        ENABLES OFFSET(0) NUMBITS(4) [],
        PCIPM_L1_2 OFFSET(0) NUMBITS(1) [],
        PCIPM_L1_1 OFFSET(1) NUMBITS(1) [],
        ASPM_L1_2 OFFSET(2) NUMBITS(1) [],
        ASPM_L1_1 OFFSET(3) NUMBITS(1) [],
        /// Of a port that faces downstream only.
        CM_RESTORE_TIME OFFSET(8) NUMBITS(8) [],
        /// In units of 32^scale ns. Of a port with ASPM L1.2 only.
        LTR_L1_2_THRESHOLD_VALUE OFFSET(16) NUMBITS(10) [],
        LTR_L1_2_THRESHOLD_SCALE OFFSET(29) NUMBITS(3) []
    ],
    /// L1 PM Substates Control 2 dword at L1 PM Substates capability+0Ch:
    /// T_POWER_ON, encoded as in the Capabilities dword.
    pub PCI_L1SS_CONTROL_2 [
        T_POWER_ON_SCALE OFFSET(0) NUMBITS(2) [
            Us2 = 0,
            Us10 = 1,
            Us100 = 2
        ],
        T_POWER_ON_VALUE OFFSET(3) NUMBITS(5) []
    ],
    /// Root Error Status dword at AER capability+30h.
    pub PCI_AER_ROOT_ERROR_STATUS [
        /// The error messages received, each bit write-1-to-clear.
        RECEIVED OFFSET(0) NUMBITS(7) [],
        INTERRUPT_MESSAGE OFFSET(27) NUMBITS(5) []
    ]
];

register_bitfields! [u16,
    /// PCI Express Capabilities word, at offset 0x02 within the capability.
    pub PCI_EXPRESS_CAPABILITIES [
        VERSION OFFSET(0) NUMBITS(4) [],
        DEVICE_PORT_TYPE OFFSET(4) NUMBITS(4) [
            Endpoint=0,
            LegacyEndpoint=1,
            RootPort=4,
            UpstreamPort=5,
            DownstreamPort=6,
            PcieToPciBridge=7,
            PciToPcieBridge=8,
            IntegratedEndpoint=9,
            EventCollector=10
        ],
        SLOT_IMPLEMENTED OFFSET(8) NUMBITS(1) []
    ],
    /// Device Control word at PCI Express capability+08h.
    pub PCI_EXPRESS_DEVICE_CONTROL [
        /// Payload the function sends and accepts, 128 bytes << value.
        MAX_PAYLOAD_SIZE OFFSET(5) NUMBITS(3) [],
        MAX_READ_REQUEST_SIZE OFFSET(12) NUMBITS(3) [
            Bytes128 = 0,
            Bytes256 = 1,
            Bytes512 = 2,
            Bytes1024 = 3,
            Bytes2048 = 4,
            Bytes4096 = 5
        ]
    ],
    /// Link Control word at PCI Express capability+10h.
    pub PCI_EXPRESS_LINK_CONTROL [
        /// Bit 0 is L0s, bit 1 is L1.
        ASPM_CONTROL OFFSET(0) NUMBITS(2) [
            Disabled = 0,
            L0s = 1,
            L1 = 2,
            L0sL1 = 3
        ],
        /// Reads as zero.
        RETRAIN_LINK OFFSET(5) NUMBITS(1) [],
        COMMON_CLOCK OFFSET(6) NUMBITS(1) []
    ],
    /// Link Status word at PCI Express capability+12h.
    pub PCI_EXPRESS_LINK_STATUS [
        SPEED OFFSET(0) NUMBITS(4) [],
        WIDTH OFFSET(4) NUMBITS(6) [],
        TRAINING OFFSET(11) NUMBITS(1) [],
        /// The function uses the reference clock of its connector.
        SLOT_CLOCK OFFSET(12) NUMBITS(1) [],
        DLL_ACTIVE OFFSET(13) NUMBITS(1) []
    ],
    /// Device Control 2 word at PCI Express capability+28h.
    pub PCI_EXPRESS_DEVICE_CONTROL_2 [
        ARI_FORWARDING OFFSET(5) NUMBITS(1) [],
        LTR OFFSET(10) NUMBITS(1) []
    ],
    /// ACS Capability word at ACS capability+04h and ACS Control word at
    /// +06h: a control bit enables what the same capability bit offers.
    pub PCI_ACS [
        SOURCE_VALIDATION OFFSET(0) NUMBITS(1) [],
        P2P_REQUEST_REDIRECT OFFSET(2) NUMBITS(1) [],
        P2P_COMPLETION_REDIRECT OFFSET(3) NUMBITS(1) [],
        UPSTREAM_FORWARDING OFFSET(4) NUMBITS(1) []
    ],
    /// SR-IOV Control word at SR-IOV extended capability +08h (PCIe §9.3.3.3).
    pub PCI_SRIOV_CONTROL [
        VF_ENABLE OFFSET(0) NUMBITS(1) [],
        VF_MIGRATION_ENABLE OFFSET(1) NUMBITS(1) [],
        VF_MIGRATION_INT_ENABLE OFFSET(2) NUMBITS(1) [],
        VF_MSE OFFSET(3) NUMBITS(1) [],
        ARI_HIERARCHY OFFSET(4) NUMBITS(1) []
    ],
    /// PCI command register bitfields.
    pub PCI_COMMAND_BITS [
        IO_SPACE OFFSET(0) NUMBITS(1) [],
        MEMORY_SPACE OFFSET(1) NUMBITS(1) [],
        BUS_MASTER OFFSET(2) NUMBITS(1) [],
        SPECIAL_CYCLES OFFSET(3) NUMBITS(1) [],
        MEM_WRITE_INVALIDATE OFFSET(4) NUMBITS(1) [],
        VGA_PALETTE_SNOOP OFFSET(5) NUMBITS(1) [],
        PARITY_ERROR_RESPONSE OFFSET(6) NUMBITS(1) [],
        SERR_ENABLE OFFSET(8) NUMBITS(1) [],
        FAST_BACK_TO_BACK OFFSET(9) NUMBITS(1) [],
        INT_DISABLE OFFSET(10) NUMBITS(1) []
    ],
    /// Type-1 memory base/limit word; address bits [31:20]. The limit is inclusive.
    pub PCI_BRIDGE_MEMORY_BOUND [ADDRESS OFFSET(4) NUMBITS(12) []],
    /// Type-1 bridge control for forwarding the legacy VGA apertures.
    pub PCI_BRIDGE_CONTROL_BITS [
        VGA_ENABLE OFFSET(3) NUMBITS(1) [],
        VGA_16BIT_DECODE OFFSET(4) NUMBITS(1) [],
        /// W1C: keep zero when changing forwarding policy.
        DISCARD_TIMER_STATUS OFFSET(10) NUMBITS(1) []
    ],
    /// PCI status register bitfields. Many bits are write-1-to-clear; avoid
    /// generic read-modify-write helpers for clearing status.
    pub PCI_STATUS_BITS [
        CAPABILITIES_LIST OFFSET(4) NUMBITS(1) [],
        MASTER_DATA_PARITY_ERROR OFFSET(8) NUMBITS(1) [],
        SIGNALED_TARGET_ABORT OFFSET(11) NUMBITS(1) [],
        RECEIVED_TARGET_ABORT OFFSET(12) NUMBITS(1) [],
        RECEIVED_MASTER_ABORT OFFSET(13) NUMBITS(1) [],
        SIGNALED_SYSTEM_ERROR OFFSET(14) NUMBITS(1) [],
        DETECTED_PARITY_ERROR OFFSET(15) NUMBITS(1) []
    ],
];
