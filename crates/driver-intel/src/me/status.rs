// SPDX-License-Identifier: MIT OR Apache-2.0

use fstart_pci::ecam::EcamDevice;
use tock_registers::{LocalRegisterCopy, register_bitfields};

pub const PCI_ME_HFS: u16 = 0x40;
pub const PCI_ME_UMA: u16 = 0x44;
pub const PCI_ME_GMES: u16 = 0x48;
pub const PCI_ME_H_GS: u16 = 0x4c;
pub const PCI_ME_HERES: u16 = 0xbc;
pub const PCI_ME_HER_BASE: u16 = 0xc0;

register_bitfields![u32,
    /// `PCI_ME_HFS` / `HFS1` (PCI 0x40, 32 bits).
    pub HFS [
        WORKING_STATE OFFSET(0) NUMBITS(4) [
            Reset = 0,
            Init = 1,
            Recovery = 2,
            Normal = 5,
            Wait = 6,
            Transition = 7,
            Invalid = 8
        ],
        MFG_MODE OFFSET(4) NUMBITS(1) [],
        FPT_BAD OFFSET(5) NUMBITS(1) [],
        OPERATION_STATE OFFSET(6) NUMBITS(3) [],
        FW_INIT_COMPLETE OFFSET(9) NUMBITS(1) [],
        FT_BUP_LD_FLR OFFSET(10) NUMBITS(1) [],
        UPDATE_IN_PROGRESS OFFSET(11) NUMBITS(1) [],
        ERROR_CODE OFFSET(12) NUMBITS(4) [],
        OPERATION_MODE OFFSET(16) NUMBITS(4) [
            Normal = 0,
            Debug = 2,
            Disabled = 3,
            OverrideJumper = 4,
            OverrideMei = 5,
            Sps = 15
        ],
        BOOT_OPTIONS_PRESENT OFFSET(24) NUMBITS(1) [],
        ACK_DATA OFFSET(25) NUMBITS(3) [
            NoDid = 0,
            Reset = 1,
            PowerCycle = 2,
            S3 = 3,
            S4 = 4,
            S5 = 5,
            GlobalReset = 6,
            Continue = 7
        ],
        BIOS_MSG_ACK OFFSET(28) NUMBITS(4) [
            DramAck = 1
        ]
    ],
    /// `PCI_ME_UMA` (PCI 0x44, 32 bits).
    pub UMA [
        SIZE OFFSET(0) NUMBITS(6) [],
        VALID OFFSET(16) NUMBITS(1) []
    ],
    /// `PCI_ME_GMES` / `HFS2` (PCI 0x48, 32 bits).
    pub GMES [
        BIST_IN_PROGRESS OFFSET(0) NUMBITS(1) [],
        ICC_PROGRESS OFFSET(1) NUMBITS(2) [],
        INVOKE_MEBX OFFSET(3) NUMBITS(1) [],
        CPU_REPLACED OFFSET(4) NUMBITS(1) [],
        MBP_READY OFFSET(5) NUMBITS(1) [],
        MFS_FAILURE OFFSET(6) NUMBITS(1) [],
        WARM_RESET_REQUEST OFFSET(7) NUMBITS(1) [],
        CPU_REPLACED_VALID OFFSET(8) NUMBITS(1) [],
        FW_UPDATE_IPU OFFSET(11) NUMBITS(1) [],
        MBP_CLEARED OFFSET(13) NUMBITS(1) [],
        CURRENT_STATE OFFSET(16) NUMBITS(8) [],
        CURRENT_PMEVENT OFFSET(24) NUMBITS(4) [],
        PROGRESS_CODE OFFSET(28) NUMBITS(4) []
    ],
    /// `PCI_ME_H_GS` (PCI 0x4c, 32 bits).
    pub H_GS [
        UMA_BASE OFFSET(0) NUMBITS(16) [],
        STATUS OFFSET(24) NUMBITS(4) [
            Success = 0,
            NoMemory = 1,
            Error = 2
        ],
        INIT_DONE OFFSET(28) NUMBITS(4) []
    ],
    /// `PCI_ME_HERES` (PCI 0xbc, 32 bits).
    pub HERES [
        ALGORITHM OFFSET(0) NUMBITS(4) [
            Sha1 = 0,
            Sha256 = 2
        ],
        FEATURE_PRESENT OFFSET(30) NUMBITS(1) [],
        VALID OFFSET(31) NUMBITS(1) []
    ]
];

#[must_use]
pub fn is_normal(hfs_raw: u32) -> bool {
    let hfs = LocalRegisterCopy::<u32, HFS::Register>::new(hfs_raw);
    hfs.matches_all(HFS::WORKING_STATE::Normal + HFS::OPERATION_MODE::Normal)
        && !hfs.is_set(HFS::FPT_BAD)
}

#[must_use]
pub fn is_disabled_mode(hfs_raw: u32) -> bool {
    let hfs = LocalRegisterCopy::<u32, HFS::Register>::new(hfs_raw);
    matches!(
        hfs.read_as_enum(HFS::OPERATION_MODE),
        Some(HFS::OPERATION_MODE::Value::Debug | HFS::OPERATION_MODE::Value::Disabled)
    )
}

pub fn extend_valid(me: EcamDevice) -> bool {
    if !me.is_present() {
        return false;
    }
    let status = LocalRegisterCopy::<u32, HERES::Register>::new(me.read32(PCI_ME_HERES));
    if !status.is_set(HERES::FEATURE_PRESENT) {
        fstart_log::error!("ME: extend feature not present");
        return false;
    }
    if !status.is_set(HERES::VALID) {
        fstart_log::error!("ME: extend register not valid");
        return false;
    }
    let count = match status.read_as_enum(HERES::ALGORITHM) {
        Some(HERES::ALGORITHM::Value::Sha1) => 5,
        Some(HERES::ALGORITHM::Value::Sha256) => 8,
        None => {
            fstart_log::error!("ME: unknown extend algorithm");
            return false;
        }
    };
    for index in 0..count {
        fstart_log::info!(
            "ME: extend[{}] = {:#010x}",
            index,
            me.read32(PCI_ME_HER_BASE + 4 * index)
        );
    }
    true
}

pub fn log_status(hfs: u32, gmes: u32) {
    let hfs = LocalRegisterCopy::<u32, HFS::Register>::new(hfs);
    let gmes = LocalRegisterCopy::<u32, GMES::Register>::new(gmes);
    const CWS: [&str; 9] = [
        "Reset",
        "Initializing",
        "Recovery",
        "Test",
        "Disabled",
        "Normal",
        "Platform Disable Wait",
        "OP State Transition",
        "Invalid CPU Plugged In",
    ];
    const OPSTATE: [&str; 8] = [
        "Preboot",
        "M0 with UMA",
        "unknown",
        "unknown",
        "M3 without UMA",
        "M0 without UMA",
        "Bring up",
        "M0 without UMA but with error",
    ];
    const OPMODE: [&str; 6] = [
        "Normal",
        "unknown",
        "Debug or Disabled by AltDisableBit",
        "Soft Temporary Disable",
        "Security Override via Jumper",
        "Security Override via MEI Message",
    ];
    const PROGRESS: [&str; 7] = [
        "ROM Phase",
        "BUP Phase",
        "uKernel Phase",
        "Policy Module",
        "Module Loading",
        "Unknown",
        "Host Communication",
    ];
    let name = |table: &[&'static str], index: u32| -> &'static str {
        table.get(index as usize).copied().unwrap_or("unknown")
    };
    let yes = |set: bool| if set { "YES" } else { "NO" };
    fstart_log::info!(
        "ME: FPT {}, bringup loader failure {}, init complete {}, mfg mode {}",
        if hfs.is_set(HFS::FPT_BAD) {
            "BAD"
        } else {
            "OK"
        },
        yes(hfs.is_set(HFS::FT_BUP_LD_FLR)),
        yes(hfs.is_set(HFS::FW_INIT_COMPLETE)),
        yes(hfs.is_set(HFS::MFG_MODE))
    );
    fstart_log::info!(
        "ME: working state {}, operation state {}, mode {}, error {}",
        name(&CWS, hfs.read(HFS::WORKING_STATE)),
        name(&OPSTATE, hfs.read(HFS::OPERATION_STATE)),
        name(&OPMODE, hfs.read(HFS::OPERATION_MODE)),
        hfs.read(HFS::ERROR_CODE)
    );
    fstart_log::info!(
        "ME: progress {} state {:#x}, PM event {:#x}",
        name(&PROGRESS, gmes.read(GMES::PROGRESS_CODE)),
        gmes.read(GMES::CURRENT_STATE),
        gmes.read(GMES::CURRENT_PMEVENT)
    );
}
