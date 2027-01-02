use crate::heci::{Budgets, MmioTransport};
pub use crate::me::boot::{BiosPath as MeBiosPath, DidAction as MeAction};
use crate::me::{
    bind_legacy_mmio, boot, disable_pci_decode, heci1,
    mbp::{self, StreamMatch},
    mkhi::{self, EopReply},
    status::{GMES, H_GS, HFS, PCI_ME_GMES, PCI_ME_H_GS, PCI_ME_HFS, extend_valid, log_status},
};
use crate::restart::Restart;
pub use crate::southbridge::options::MeState;
use embedded_hal::delay::DelayNs;
use fstart_core::services::ServiceError;
use fstart_pci::ecam::EcamDevice;
use tock_registers::interfaces::ReadWriteable;
use tock_registers::{LocalRegisterCopy, register_bitfields};

pub const DEVID_ME_7: u16 = 0x1c3a;
pub const DEVID_ME_8: u16 = 0x1e3a;

const MKHI_DISABLE_RULE_ID: u32 = 0x06;
const SOFT_DISABLE_REQUEST: [u8; 6] = [6, 0, 0, 0, 1, 0];

register_bitfields![u8,
    ME_CONTROL_STATE [
        DISABLED OFFSET(0) NUMBITS(1) [],
        ATTEMPTED OFFSET(1) NUMBITS(1) []
    ]
];

const ME_STATE_PREV: &str = "me_state_prev";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MeStateGuard {
    window: fstart_options::cmos::Window,
}

impl MeStateGuard {
    #[must_use]
    pub const fn new(window: fstart_options::cmos::Window) -> Self {
        Self { window }
    }

    fn store(self) -> fstart_options::cmos::Cmos<fstart_driver_rtc::Cmos> {
        fstart_options::cmos::Cmos::new(self.window, fstart_driver_rtc::Cmos)
    }

    fn load(self) -> Option<u8> {
        use fstart_options::Source;
        let value = self.store().read(ME_STATE_PREV).ok().flatten()?;
        u8::try_from(value).ok()
    }

    fn save(self, state: MeState) -> Result<(), ServiceError> {
        if self
            .store()
            .write(ME_STATE_PREV, u32::from(state.marker()))
            .is_err()
        {
            fstart_log::error!("intel-me: cannot persist transition guard; ME left as it is");
            return Err(ServiceError::HardwareError);
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MeControl {
    pub state: MeState,
    pub guard: MeStateGuard,
}

pub enum ControlTarget<'a> {
    Normal(&'a mut MmioTransport),
    Disabled,
}

trait Marker {
    fn marker(self) -> u8;
}

impl Marker for MeState {
    fn marker(self) -> u8 {
        (ME_CONTROL_STATE::DISABLED.val(u8::from(self == Self::Disabled))
            + ME_CONTROL_STATE::ATTEMPTED::SET)
            .value
    }
}

fn bios_path_from_status(device_id: u16, hfs: u32, gmes: u32) -> MeBiosPath {
    let mut path = MeBiosPath::from_hfs(hfs, true);
    // MBP belongs to normal ME 8 startup, not soft-disable mode; its absence
    // must not prevent the H_GS re-enable path.
    if path == MeBiosPath::Normal && device_id == DEVID_ME_8 && !GMES::MBP_READY.is_set(gmes) {
        path = MeBiosPath::Error;
    }
    path
}

impl MeControl {
    fn transition(
        self,
        path: MeBiosPath,
        mode: u32,
        previous: Option<u8>,
    ) -> Result<Option<MeState>, ServiceError> {
        let current = match path {
            MeBiosPath::Normal => MeState::Normal,
            MeBiosPath::Disable if mode == HFS::OPERATION_MODE::Value::Disabled as u32 => {
                MeState::Disabled
            }
            _ => return Ok(None),
        };
        if current == self.state {
            return Ok(None);
        }
        if previous == Some(self.state.marker()) {
            fstart_log::error!(
                "intel-me: state transition already attempted; refusing another reset"
            );
            return Err(ServiceError::HardwareError);
        }
        Ok(Some(self.state))
    }
}

pub fn perform_action(action: MeAction) -> Result<(), Restart> {
    use super::regs::{ETR3, LpcConfig};
    action.perform(|global| {
        // SAFETY: the PCH LPC bridge is the fixed 00:1f.0 and ECAM is up.
        let lpc = unsafe { EcamDevice::from_devfn(0, super::dev::LPC).regs::<LpcConfig>() };
        lpc.etr3.modify(ETR3::CF9GR.val(u32::from(global)));
    })
}

pub struct Me {
    dev: EcamDevice,
}

impl Default for Me {
    fn default() -> Self {
        Self::new()
    }
}

impl Me {
    #[must_use]
    pub fn new() -> Self {
        Self { dev: heci1() }
    }

    fn present(&self) -> bool {
        let id = self.dev.read32(0);
        !matches!(id, 0xffff_ffff | 0 | 0x0000_ffff | 0xffff_0000)
    }

    pub fn early_init(&self) -> bool {
        fstart_log::info!("intel-me: early init");
        if !self.present() {
            fstart_log::info!("intel-me: MEI device absent");
            return false;
        }
        match boot::wait_uma_ready(self.dev, boot::LEGACY_POLL_US) {
            Ok(()) => {
                fstart_log::info!("intel-me: ME firmware is ready");
                true
            }
            Err(ServiceError::Timeout) => {
                fstart_log::error!("intel-me: ME is not ready");
                false
            }
            Err(_) => {
                fstart_log::warn!("intel-me: ME has bad firmware");
                false
            }
        }
    }

    #[must_use]
    pub fn uma_size_mib(&self) -> u32 {
        let size = boot::uma_size_mib(self.dev);
        if size != 0 {
            fstart_log::info!("intel-me: requested {} MiB UMA", size);
        } else {
            fstart_log::info!("intel-me: invalid UMA size");
        }
        size
    }

    pub fn cpu_replaced(&self, since_boot_ms: u32) -> Result<bool, MeAction> {
        if !self.present() {
            return Ok(false);
        }
        let remaining_us = 50u32.saturating_sub(since_boot_ms).saturating_mul(1000);
        let Some(status) = boot::poll_cpu_replacement(self.dev, remaining_us) else {
            fstart_log::info!("intel-me: CPU replaced is not valid, assuming not replaced");
            return Ok(false);
        };
        if status.warm_reset_for_df {
            fstart_log::info!("intel-me: CPU was replaced and warm reset required");
            return Err(MeAction::Reset);
        }
        if status.replaced {
            fstart_log::info!("intel-me: full memory training required");
            return Ok(true);
        }
        Ok(false)
    }

    pub fn init_done(&self, uma_base_mib: u32) -> MeAction {
        if !self.present() {
            return MeAction::Continue;
        }
        let hfs = LocalRegisterCopy::<u32, HFS::Register>::new(self.dev.read32(PCI_ME_HFS));
        let debug = hfs.matches_all(HFS::OPERATION_MODE::Debug);
        if !hfs.matches_all(HFS::OPERATION_MODE::Normal) {
            fstart_log::info!(
                "intel-me: wrong mode {}",
                hfs.read(HFS::OPERATION_MODE) as u8
            );
        }
        if hfs.read(HFS::ERROR_CODE) != 0 {
            fstart_log::info!("intel-me: HFS error {}", hfs.read(HFS::ERROR_CODE) as u8);
        }
        log_gmes(self.dev.read32(PCI_ME_GMES));
        fstart_log::info!("intel-me: telling the ME that DRAM is ready");
        self.dev.write32(
            PCI_ME_H_GS,
            boot::encode_pci_did(0, (uma_base_mib & 0xffff) as u16),
        );
        let mut hfs_raw = self.dev.read32(PCI_ME_HFS);
        if debug {
            fstart_log::info!("intel-me: ME reports disabled, not waiting for a response");
        } else {
            fstart_arch::udelay(100);
            for _ in 0..=5000 {
                fstart_arch::udelay(1000);
                hfs_raw = self.dev.read32(PCI_ME_HFS);
                if LocalRegisterCopy::<u32, HFS::Register>::new(hfs_raw)
                    .matches_all(HFS::BIOS_MSG_ACK::DramAck)
                {
                    break;
                }
            }
        }
        log_gmes(self.dev.read32(PCI_ME_GMES));
        let action = MeAction::from_hfs(hfs_raw);
        fstart_log::info!(
            "intel-me: requested BIOS action {}",
            HFS::ACK_DATA.read(hfs_raw) as u8
        );
        action
    }

    pub fn log_status(&self) {
        if !self.present() {
            fstart_log::info!("intel-me: MEI device absent");
            return;
        }
        log_status(self.dev.read32(PCI_ME_HFS), self.dev.read32(PCI_ME_GMES));
    }

    #[must_use]
    pub fn device_id(&self) -> Option<u16> {
        self.present().then(|| self.dev.device_id())
    }

    #[must_use]
    pub fn bios_path(&self, s3_wake: bool) -> MeBiosPath {
        if s3_wake {
            return MeBiosPath::S3Wake;
        }
        let Some(did) = self.device_id() else {
            return MeBiosPath::Disable;
        };
        let hfs = self.dev.read32(PCI_ME_HFS);
        let gmes = self.dev.read32(PCI_ME_GMES);
        log_status(hfs, gmes);
        bios_path_from_status(did, hfs, gmes)
    }

    pub fn apply_control(
        &self,
        control: MeControl,
        target: ControlTarget<'_>,
    ) -> Result<MeAction, ServiceError> {
        let did = self.device_id().ok_or(ServiceError::NotInitialized)?;
        if !matches!(did, DEVID_ME_7 | DEVID_ME_8) {
            return Err(ServiceError::HardwareError);
        }
        let hfs = LocalRegisterCopy::<u32, HFS::Register>::new(self.dev.read32(PCI_ME_HFS));
        let mode = hfs.read(HFS::OPERATION_MODE);
        let path = match &target {
            ControlTarget::Normal(_) => MeBiosPath::Normal,
            ControlTarget::Disabled => MeBiosPath::Disable,
        };
        // Status can change while the MBP/version exchange is in progress.
        if hfs.is_set(HFS::FPT_BAD)
            || hfs.is_set(HFS::UPDATE_IN_PROGRESS)
            || hfs.read(HFS::ERROR_CODE) != 0
            || (path == MeBiosPath::Normal
                && !hfs.matches_all(HFS::WORKING_STATE::Normal + HFS::OPERATION_MODE::Normal))
        {
            return Err(ServiceError::HardwareError);
        }
        if path == MeBiosPath::Disable && mode != HFS::OPERATION_MODE::Value::Disabled as u32 {
            fstart_log::error!("intel-me: requested policy cannot change this operation mode");
            return Err(ServiceError::HardwareError);
        }
        let previous = control.guard.load();
        let transition = control.transition(path, mode, previous)?;
        // Persist before the command: even an ambiguous failure must not
        // cause an automatic retry/reset loop on the next boot. The options
        // can fill the store: then the ME stays as it is.
        if previous != Some(control.state.marker()) && control.guard.save(control.state).is_err() {
            return Ok(MeAction::Continue);
        }
        match (transition, target) {
            (None, _) => return Ok(MeAction::Continue),
            (Some(MeState::Disabled), ControlTarget::Normal(transport)) => {
                fstart_log::info!("intel-me: entering soft temporary disable mode");
                let mut delay = fstart_arch::x86::Udelay;
                enter_soft_temp_disable(transport, &mut delay)?;
                // An ACK alone is too early to reset; ME needs one second to
                // commit the requested state.
                fstart_arch::udelay(1_000_000);
            }
            (Some(MeState::Normal), ControlTarget::Disabled) => {
                fstart_log::info!("intel-me: leaving soft temporary disable mode");
                // H_GS = 0x20000000, not an MKHI enable request.
                self.dev.write32(PCI_ME_H_GS, H_GS::INIT_DONE.val(2).value);
                let ready = (0..400).any(|_| {
                    fstart_arch::udelay(50_000);
                    HFS::FW_INIT_COMPLETE.is_set(self.dev.read32(PCI_ME_HFS))
                });
                if !ready {
                    fstart_log::error!("intel-me: enable timed out after 20 seconds");
                    return Err(ServiceError::Timeout);
                }
            }
            _ => return Err(ServiceError::HardwareError),
        }
        Ok(MeAction::GlobalReset)
    }

    pub fn extend_valid(&self) -> bool {
        extend_valid(self.dev)
    }

    /// # Safety
    /// Caller must exclusively own MEI1 BAR0 for the lifetime of the returned
    /// transport (no aliasing `mei()` calls or `hide()` while live).
    pub unsafe fn mei(&self) -> Option<MmioTransport> {
        // SAFETY: forwarded from caller; BAR0 is the 16-byte MEI MMIO window.
        let mut transport = unsafe { bind_legacy_mmio(self.dev, Budgets::LEGACY_1S) }.ok()?;
        transport.set_host_ready();
        Some(transport)
    }

    pub fn hide(&self, hide: impl FnOnce()) {
        disable_pci_decode(self.dev);
        hide();
    }

    pub fn finalize(&self) -> Result<(), Restart> {
        let Some(did) = self.device_id() else {
            return Ok(());
        };
        let hfs = LocalRegisterCopy::<u32, HFS::Register>::new(self.dev.read32(PCI_ME_HFS));
        if hfs.is_set(HFS::FPT_BAD)
            || !hfs.matches_all(HFS::WORKING_STATE::Normal + HFS::OPERATION_MODE::Normal)
        {
            return Ok(());
        }
        let mut delay = fstart_arch::x86::Udelay;
        // SAFETY: `finalize` runs alone at lockdown after earlier MEI handles are dropped.
        let bound = unsafe { self.mei() };
        match (did, bound) {
            (DEVID_ME_7, Some(mut transport)) => {
                match transport
                    .ensure_legacy_ready(&mut delay)
                    .map_err(mkhi::Error::from)
                    .and_then(|()| {
                        mkhi::exchange_exact(
                            &mut transport,
                            mkhi::GROUP_GEN,
                            mkhi::CMD_END_OF_POST,
                            &[],
                            &mut [],
                            &mut delay,
                        )
                    }) {
                    Ok(()) => fstart_log::info!("intel-me: END OF POST successful"),
                    Err(_) => fstart_log::error!("intel-me: END OF POST failed"),
                }
            }
            (DEVID_ME_8, Some(mut transport)) => {
                match transport
                    .ensure_legacy_ready(&mut delay)
                    .map_err(mkhi::Error::from)
                    .and_then(|()| mkhi::send_eop(&mut transport, &mut delay))
                {
                    Ok(EopReply::Continue) => {
                        fstart_log::info!("intel-me: END OF POST successful (0)");
                    }
                    Ok(EopReply::Action1) => {
                        fstart_log::info!("intel-me: EOP requested global reset");
                        perform_action(MeAction::GlobalReset)?;
                    }
                    Err(_) => fstart_log::error!("intel-me: END OF POST failed"),
                }
            }
            (did, _) => fstart_log::error!("intel-me: no finalize handler for ME {:#x}", did),
        }
        disable_pci_decode(self.dev);
        Ok(())
    }
}

pub fn enter_soft_temp_disable(
    transport: &mut MmioTransport,
    delay: &mut impl DelayNs,
) -> Result<(), ServiceError> {
    let mut response = [0u8; 4];
    mkhi::exchange_exact(
        transport,
        mkhi::GROUP_FWCAPS,
        mkhi::CMD_FWCAPS_SET_RULE,
        &SOFT_DISABLE_REQUEST,
        &mut response,
        delay,
    )?;
    if u32::from_le_bytes(response) != MKHI_DISABLE_RULE_ID {
        fstart_log::error!("intel-me: disable response has wrong rule ID");
        return Err(ServiceError::HardwareError);
    }
    Ok(())
}

pub fn log_firmware_version(
    transport: &mut MmioTransport,
    delay: &mut impl DelayNs,
) -> Result<(), ServiceError> {
    transport.initialize_host_first(delay)?;
    let mut raw = [0u8; 16];
    mkhi::exchange_exact(
        transport,
        mkhi::GROUP_GEN,
        mkhi::CMD_GET_FW_VERSION,
        &[],
        &mut raw,
        delay,
    )?;
    let mut version = [0u32; 4];
    for (slot, chunk) in version.iter_mut().zip(raw.as_chunks::<4>().0) {
        *slot = u32::from_le_bytes(*chunk);
    }
    fstart_log::info!(
        "intel-me: firmware {}.{}.{}.{}, recovery {}.{}.{}.{}",
        version[0] >> 16,
        version[0] & 0xffff,
        version[1] & 0xffff,
        version[1] >> 16,
        version[2] >> 16,
        version[2] & 0xffff,
        version[3] & 0xffff,
        version[3] >> 16
    );
    Ok(())
}

pub fn read_mbp(
    transport: &mut MmioTransport,
    delay: &mut impl DelayNs,
) -> Result<(), ServiceError> {
    transport.initialize_host_first(delay)?;
    transport.read_raw_fifo(|avail, read| {
        mbp::drain_raw_stream(avail, StreamMatch::Prefix, read, |item, words| {
            let id = ((item.item_id as u16) << 8) | (item.app_id as u16);
            if id == 0x101 && words.len() >= 2 {
                fstart_log::info!(
                    "intel-me: firmware {}.{}.{}.{}",
                    words[0] & 0xffff,
                    words[0] >> 16,
                    words[1] & 0xffff,
                    words[1] >> 16
                );
            }
        })
    })??;
    transport.signal_host_ig();
    transport.wait_host_ig_cleared(delay)?;
    Ok(())
}

fn log_gmes(raw: u32) {
    let gmes = LocalRegisterCopy::<u32, GMES::Register>::new(raw);
    fstart_log::info!(
        "intel-me: FWS2 {:#x}: state {:#x} progress {:#x} pm event {:#x} cpu replaced {}/{}",
        raw,
        gmes.read(GMES::CURRENT_STATE),
        gmes.read(GMES::PROGRESS_CODE),
        gmes.read(GMES::CURRENT_PMEVENT),
        gmes.read(GMES::CPU_REPLACED),
        gmes.read(GMES::CPU_REPLACED_VALID),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    fn control(state: MeState) -> MeControl {
        MeControl {
            state,
            guard: MeStateGuard::new(fstart_options::cmos::Window {
                first: 0x40,
                last: 0x77,
            }),
        }
    }

    #[test]
    fn policy_changes_are_guarded_and_idempotent() {
        let disabled = HFS::OPERATION_MODE::Value::Disabled as u32;
        let off = control(MeState::Disabled);
        let on = control(MeState::Normal);
        assert_eq!(
            off.transition(MeBiosPath::Normal, 0, None),
            Ok(Some(off.state))
        );
        assert_eq!(
            off.transition(MeBiosPath::Normal, 0, Some(on.state.marker())),
            Ok(Some(off.state))
        );
        assert!(
            off.transition(MeBiosPath::Normal, 0, Some(off.state.marker()))
                .is_err()
        );
        assert_eq!(
            off.transition(MeBiosPath::Disable, disabled, Some(off.state.marker())),
            Ok(None)
        );
        assert_eq!(
            on.transition(MeBiosPath::Disable, disabled, Some(off.state.marker())),
            Ok(Some(on.state))
        );
        assert!(
            on.transition(MeBiosPath::Disable, disabled, Some(on.state.marker()))
                .is_err()
        );
        assert_eq!(
            on.transition(MeBiosPath::Normal, 0, Some(on.state.marker())),
            Ok(None)
        );
    }

    #[test]
    fn policy_never_transitions_on_s3_recovery_errors_updates_or_override() {
        for state in [MeState::Normal, MeState::Disabled] {
            for path in [
                MeBiosPath::S3Wake,
                MeBiosPath::Recovery,
                MeBiosPath::Error,
                MeBiosPath::FirmwareUpdate,
            ] {
                assert_eq!(control(state).transition(path, 3, None), Ok(None));
            }
            for mode in [0, 2, 4, 5] {
                assert_eq!(
                    control(state).transition(MeBiosPath::Disable, mode, None),
                    Ok(None)
                );
            }
        }
    }

    #[test]
    fn guard_record_does_not_collide_with_an_option() {
        use crate::{IntelNorthbridgeDriver, IntelSouthbridgeDriver};
        let guard = fstart_options::cmos::hash(ME_STATE_PREV);
        let keys = fstart_log::option::KNOBS
            .iter()
            .map(|k| k.meta.key)
            .chain(
                crate::sandybridge::IntelSandybridge::KNOBS
                    .iter()
                    .map(|k| k.meta.key),
            )
            .chain(super::super::IntelBd82x6x::KNOBS.iter().map(|k| k.meta.key));
        for key in keys {
            assert_ne!(fstart_options::cmos::hash(key), guard, "{key}");
        }
    }

    #[test]
    fn guard_markers_are_coreboot_me_state_prev_values() {
        assert_eq!(MeState::Normal.marker(), 2);
        assert_eq!(MeState::Disabled.marker(), 3);
    }

    #[test]
    fn bios_path_uses_recovery_state_two_and_allows_me8_reenable_without_mbp() {
        let normal = (HFS::WORKING_STATE.val(5) + HFS::OPERATION_MODE::Normal).value;
        assert_eq!(
            bios_path_from_status(DEVID_ME_7, normal, 0),
            MeBiosPath::Normal
        );
        assert_eq!(
            bios_path_from_status(DEVID_ME_8, normal, 0),
            MeBiosPath::Error
        );
        assert_eq!(
            bios_path_from_status(DEVID_ME_8, normal, GMES::MBP_READY::SET.value),
            MeBiosPath::Normal
        );
        let disabled = (HFS::WORKING_STATE.val(4) + HFS::OPERATION_MODE::Disabled).value;
        assert_eq!(
            bios_path_from_status(DEVID_ME_8, disabled, 0),
            MeBiosPath::Disable
        );
        assert_eq!(
            bios_path_from_status(DEVID_ME_7, 2, 0),
            MeBiosPath::Recovery
        );
        assert_eq!(
            bios_path_from_status(DEVID_ME_7, normal | HFS::FPT_BAD::SET.value, 0),
            MeBiosPath::Error
        );
        assert_eq!(
            bios_path_from_status(DEVID_ME_7, normal | HFS::UPDATE_IN_PROGRESS::SET.value, 0),
            MeBiosPath::FirmwareUpdate
        );
    }
}
