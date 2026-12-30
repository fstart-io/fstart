use super::regs::{FD2, VCTL, rcba_regs::Interface as _};
use super::{IntelIbexPeak, PchFunction};
use crate::heci::{Budgets, MmioTransport};
use crate::me::{
    bind_legacy_mmio,
    boot::{self, BiosPath},
    disable_pci_decode, heci1, mkhi,
    status::{self, PCI_ME_GMES, PCI_ME_HFS, extend_valid, log_status},
};
use fstart_core::mmio::MmioBus;
use fstart_core::services::ServiceError;
use fstart_pci::ecam::EcamDevice;
use tock_registers::{Read, Write};

const MKHI_SET_UMA: u8 = 0x08;

pub struct UmaChannels {
    pub dmibar: usize,
    pub rcba: usize,
    pub mchbar: usize,
}

pub fn early_status() {
    let me = heci1();
    match me.read32(0) {
        0xffff_ffff | 0 | 0x0000_ffff | 0xffff_0000 => {
            fstart_log::info!("ME: PCI device missing");
        }
        _ => log_status(me.read32(PCI_ME_HFS), me.read32(PCI_ME_GMES)),
    }
}

pub fn early_init() -> Result<(), ServiceError> {
    match boot::wait_uma_ready(heci1(), boot::LEGACY_POLL_US) {
        Ok(()) => {
            fstart_log::info!("ME: firmware ready");
            Ok(())
        }
        Err(ServiceError::Timeout) => {
            fstart_log::error!("ME: not ready");
            Err(ServiceError::Timeout)
        }
        Err(ServiceError::HardwareError) => {
            fstart_log::error!("ME: bad firmware");
            Err(ServiceError::HardwareError)
        }
        Err(e) => Err(e),
    }
}

pub fn early_uma_size() -> u32 {
    let size = boot::uma_size_mib(heci1());
    if size != 0 {
        fstart_log::info!("ME: requested {} MiB UMA", size);
    } else {
        fstart_log::info!("ME: invalid UMA size");
    }
    size
}

pub fn setup_uma(
    channels: &UmaChannels,
    hecibar: usize,
    address: u64,
    size_mib: u32,
) -> Result<(), ServiceError> {
    let me = heci1();
    if size_mib == 0 && !status::HFS::FPT_BAD.is_set(me.read32(PCI_ME_HFS)) {
        return Ok(());
    }
    if size_mib != 0 {
        // VC0, VC1, VCp and VCm lose TC7 on both ends; VCm then takes it.
        const DMIVC0RCTL: u32 = 0x014;
        const DMIVC1RCTL: u32 = 0x020;
        const DMIVCPRCTL: u32 = 0x02c;
        const DMIVCMRCTL: u32 = 0x038;
        const DMIVCMRSTS: u32 = 0x03e;
        // SAFETY: DMIBAR is a 4 KiB mapped chipset MMIO register block.
        let dmi = unsafe { fstart_core::mmio::MmioWindow::new(channels.dmibar, 0x1000) };
        // SAFETY: RCBA is enabled at this base by the southbridge.
        let rcba = unsafe { super::regs::rcba_regs::Real::new(MmioBus::from_addr(channels.rcba)) };
        dmi.clrbits32(DMIVC0RCTL, 1 << 7);
        rcba.v0ctl()
            .modify(VCTL::TC_MAP.val(rcba.v0ctl().read(VCTL::TC_MAP) & !0x80));
        dmi.clrbits32(DMIVC1RCTL, 1 << 7);
        rcba.v1ctl()
            .modify(VCTL::TC_MAP.val(rcba.v1ctl().read(VCTL::TC_MAP) & !0x80));
        dmi.clrbits32(DMIVCPRCTL, 1 << 7);
        rcba.vcpctl()
            .modify(VCTL::TC_MAP.val(rcba.vcpctl().read(VCTL::TC_MAP) & !0x80));
        dmi.clrbits32(DMIVCMRCTL, 1 << 7);
        rcba.vcmctl()
            .modify(VCTL::TC_MAP.val(rcba.vcmctl().read(VCTL::TC_MAP) & !0x80));
        rcba.vcmctl().set(0x8700_0080);
        dmi.write32(DMIVCMRCTL, 0x8700_0080);
        let negotiated = fstart_arch::wait_us(boot::LEGACY_POLL_US, || {
            !(rcba.vcmsts().is_set(super::regs::VSTS::NEGOTIATION_PENDING)
                && dmi.read16(DMIVCMRSTS) & (1 << 1) != 0)
        });
        if !negotiated {
            fstart_log::error!("ME: VCm negotiation timeout");
            return Err(ServiceError::Timeout);
        }
    }
    // SAFETY: MCHBAR is mapped for at least 4 KiB during raminit.
    let mchbar = unsafe { fstart_core::mmio::MmioWindow::new(channels.mchbar, 0x1000) };
    mchbar.write32(0x24, 0x10000 + size_mib);
    // SAFETY: HECI BAR0 was just programmed and memory-enabled above.
    let mut transport = unsafe { MmioTransport::at_16(hecibar, Budgets::LEGACY_1S) }?;
    send_uma_message(&mut transport, address, size_mib)?;
    me.write32(0x10, 0);
    me.write8(0x04, 0);
    Ok(())
}

fn send_uma_message(
    transport: &mut MmioTransport,
    address: u64,
    size_mib: u32,
) -> Result<(), ServiceError> {
    let mut delay = fstart_arch::x86::Udelay;
    transport.initialize_host_first(&mut delay)?;
    let mut message = [0u8; 22];
    message[0] = 0;
    message[1] = MKHI_SET_UMA;
    message[4..8].copy_from_slice(&0x82u32.to_le_bytes());
    message[8..16].copy_from_slice(&address.to_le_bytes());
    message[16..20].copy_from_slice(&size_mib.to_le_bytes());
    transport.send(&message, 0, mkhi::CLIENT_MKHI, &mut delay)?;
    let mut reply = [0u8; 0x48];
    let Ok(count) = transport.receive(&mut reply, 0, mkhi::CLIENT_MKHI, &mut delay) else {
        fstart_log::error!("ME: no UMA reply");
        return Ok(());
    };
    let command = reply.get(1).copied().unwrap_or(0);
    if count < 2 || command != MKHI_SET_UMA | mkhi::RESPONSE_BIT {
        fstart_log::error!("ME: HECI UMA setup failed ({:#x})", u32::from(command));
        return Err(ServiceError::HardwareError);
    }
    Ok(())
}

const fn should_hide_mei(path: BiosPath, hide_on_error: bool) -> bool {
    match path {
        BiosPath::Disable => true,
        BiosPath::Error => hide_on_error,
        BiosPath::Normal | BiosPath::Recovery | BiosPath::S3Wake | BiosPath::FirmwareUpdate => {
            false
        }
    }
}

impl IntelIbexPeak {
    fn me_path(&self, me: EcamDevice) -> BiosPath {
        if self.resume {
            return BiosPath::S3Wake;
        }
        let hfs_raw = me.read32(PCI_ME_HFS);
        log_status(hfs_raw, me.read32(PCI_ME_GMES));
        BiosPath::from_hfs(hfs_raw, false)
    }

    pub(super) fn me_init(&self) {
        if !self.config.enabled(PchFunction::Mei1) {
            return;
        }
        let me = heci1();
        if !me.is_present() {
            return;
        }
        let path = self.me_path(me);
        fstart_log::info!("ME: BIOS path {}", path.name());
        if should_hide_mei(path, self.config.hide_mei_on_error) {
            disable_pci_decode(me);
            self.rcba().fd2().modify(FD2::MEI1::SET);
            return;
        }
        if path != BiosPath::Normal {
            return;
        }
        if !extend_valid(me) {
            return;
        }
        // SAFETY: HECI BAR0 is assigned by PCI enumeration.
        let Ok(mut transport) = (unsafe { bind_legacy_mmio(me, Budgets::LEGACY_1S) }) else {
            fstart_log::info!("ME: MEI resource not present");
            return;
        };
        transport.set_host_ready();
        // The ME stays unlocked; there is no END_OF_POST on this PCH.
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resume_keeps_mei_visible_without_changing_disabled_or_error_policy() {
        for hide_on_error in [false, true] {
            assert!(!should_hide_mei(BiosPath::S3Wake, hide_on_error));
            assert!(!should_hide_mei(BiosPath::Normal, hide_on_error));
            assert!(!should_hide_mei(BiosPath::Recovery, hide_on_error));
            assert!(should_hide_mei(BiosPath::Disable, hide_on_error));
            assert_eq!(
                should_hide_mei(BiosPath::Error, hide_on_error),
                hide_on_error
            );
        }
    }
}
