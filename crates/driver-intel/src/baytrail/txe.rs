use super::{dev, did, pmc};
use crate::me::boot::DidAction;
use crate::me::status::{HFS, PCI_ME_GMES, PCI_ME_HFS, PCI_ME_UMA};
use fstart_core::services::ServiceError;
use fstart_pci::ecam::EcamDevice;
use tock_registers::Write;
use tock_registers::{LocalRegisterCopy, register_bitfields};

register_bitfields![u32,
    /// `FW_STS0` (PCI 0x40, 32 bits).
    FW_STS0 [
        DID_ACK OFFSET(28) NUMBITS(1) []
    ],
    /// `MEM_REQ` (PCI 0x44, 32 bits).
    MEM_REQ [
        SIZE_KB OFFSET(0) NUMBITS(16) [],
        INVALID OFFSET(30) NUMBITS(1) [],
        VALID OFFSET(31) NUMBITS(1) []
    ],
    /// `DID_MSG` (PCI 0x60, 32 bits).
    DID_MSG [
        DID OFFSET(28) NUMBITS(1) []
    ],
    /// `SATT1_CTRL` (PCI 0xc0, 32 bits).
    SATT_CTRL [
        ENTRY_VLD OFFSET(0) NUMBITS(1) [],
        BASE_MSB OFFSET(8) NUMBITS(4) []
    ]
];

const DID_MSG_REG: u16 = 0x60;
const UMA_HANDSHAKE_REG: u16 = 0x80;
const SATT1_CTRL: u16 = 0xc0;
const SATT1_BRG_BA_LSB: u16 = 0xc4;
const SATT1_SAP_SIZE: u16 = 0xc8;
const POLL_US: u32 = 5_000_000;

fn txe() -> EcamDevice {
    EcamDevice::new(0, dev::TXE, 0)
}

pub fn uma_size_mb(enabled: bool) -> u32 {
    // Hiding the TXE after a DRAM Init Done locks it up: skip the
    // handshake entirely when the board disables it.
    if !enabled {
        fstart_log::info!("baytrail: TXE disabled, no UMA");
        return 0;
    }
    let id = txe().device_id();
    if id & 0xfff8 != did::TXE {
        fstart_log::info!("baytrail: no TXE (device {:#06x}), no UMA", id);
        return 0;
    }
    fstart_log::debug!(
        "baytrail: TXE FWSTS0 {:#010x} FWSTS1 {:#010x}",
        txe().read32(PCI_ME_HFS),
        txe().read32(PCI_ME_GMES)
    );
    txe().write32(UMA_HANDSHAKE_REG, 0x4803_a001);
    let mut request = LocalRegisterCopy::<u32, MEM_REQ::Register>::new(0);
    for _ in 0..POLL_US / 10 {
        request.set(txe().read32(PCI_ME_UMA));
        if request.is_set(MEM_REQ::VALID) || request.is_set(MEM_REQ::INVALID) {
            break;
        }
        fstart_arch::x86::udelay(10);
    }
    if !request.is_set(MEM_REQ::VALID) {
        fstart_log::error!(
            "baytrail: TXE UMA request not valid ({:#010x})",
            request.get()
        );
        return 0;
    }
    // The request is in KiB; the vendor firmware clamps it below 32 MiB.
    let mb = (request.read(MEM_REQ::SIZE_KB) / 1024).min(31);
    fstart_log::info!("baytrail: TXE requests {} MiB UMA", mb);
    mb
}

fn set_global_reset(enable: bool) {
    use pmc::{ETR, pmc_regs::Interface as _};
    let etr = pmc::regs().etr();
    etr.modify(ETR::CWORWRE::CLEAR);
    etr.modify(if enable {
        ETR::CF9GR::SET
    } else {
        ETR::CF9GR::CLEAR
    });
}

pub fn dram_init_done(base_mb: u32, size_mb: u32) -> Result<(), ServiceError> {
    if size_mb == 0 {
        return Ok(());
    }
    let txe = txe();
    txe.write32(SATT1_BRG_BA_LSB, base_mb << 20);
    txe.or32(
        SATT1_CTRL,
        SATT_CTRL::BASE_MSB.val((base_mb >> 12) & 0xf).value,
    );
    txe.write32(SATT1_SAP_SIZE, size_mb << 20);
    txe.or32(SATT1_CTRL, SATT_CTRL::ENTRY_VLD::SET.value);
    txe.or32(DID_MSG_REG, DID_MSG::DID::SET.value);
    fstart_log::info!(
        "baytrail: TXE DID sent (UMA {} MiB at {} MiB)",
        size_mb,
        base_mb
    );

    let mut status = LocalRegisterCopy::<u32, FW_STS0::Register>::new(0);
    for _ in 0..POLL_US / 1000 {
        status.set(txe.read32(PCI_ME_HFS));
        if status.is_set(FW_STS0::DID_ACK) {
            break;
        }
        fstart_arch::x86::udelay(1000);
    }
    if !status.is_set(FW_STS0::DID_ACK) {
        fstart_log::error!("baytrail: TXE DID ACK timeout ({:#010x})", status.get());
        return Ok(());
    }
    let raw = status.get();
    fstart_log::info!(
        "baytrail: TXE DID ACK, BIOS action {}",
        HFS::ACK_DATA.read(raw)
    );
    DidAction::from_hfs(raw).execute(set_global_reset);
    Ok(())
}
