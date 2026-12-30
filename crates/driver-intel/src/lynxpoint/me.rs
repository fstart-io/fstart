use super::{
    PchGen, lpc_regs, rcba_regs,
    regs::{ETR3, FD2, lynx_point_lpc_config::Interface as _, rcba_regs::Interface as _},
};
use crate::heci::{Budgets, MmioTransport};
use crate::me::{
    bind_legacy_mmio, boot, disable_pci_decode, heci1,
    mbp::{self, StreamMatch},
    mkhi::{self, CLIENT_ICC, CLIENT_MKHI, EopReply, MkhiHeader},
    status::{
        self, GMES, HFS, PCI_ME_GMES, PCI_ME_H_GS, PCI_ME_HFS, PCI_ME_UMA, UMA, extend_valid,
        is_normal, log_status,
    },
};
use embedded_hal::delay::DelayNs;
use fstart_core::services::ServiceError;
use fstart_pci::ecam::EcamDevice;
use tock_registers::{Read, Write};

const H_GS2: u16 = 0x70;
const MBP_GIVE_UP: u32 = 1;

fn set_global_reset(global: bool) {
    lpc_regs().etr3().modify(ETR3::CF9GR.val(u32::from(global)));
}

pub fn uma() -> Result<u32, ServiceError> {
    let me = heci1();
    if me.vendor_id() != 0x8086 {
        fstart_log::warn!("ME: MEI hidden, no UMA");
        return Ok(0);
    }
    if !fstart_arch::x86::wait_us(boot::LEGACY_POLL_US, || {
        UMA::VALID.is_set(me.read32(PCI_ME_UMA))
    }) {
        fstart_log::error!("ME: not ready, no UMA");
        return Ok(0);
    }
    if HFS::FPT_BAD.is_set(me.read32(PCI_ME_HFS)) {
        fstart_log::warn!("ME: bad firmware");
    }
    Ok(UMA::SIZE.read(me.read32(PCI_ME_UMA)))
}

pub fn replaced() -> bool {
    let Some(status) = boot::poll_cpu_replacement(heci1(), 50_000) else {
        return true;
    };
    if status.warm_reset_for_df {
        reset(false, false);
    }
    status.replaced
}

pub fn reset(global: bool, power_cycle: bool) -> ! {
    set_global_reset(global);
    if power_cycle {
        fstart_arch::x86::boot::full_reset()
    } else {
        fstart_arch::x86::boot::system_reset(true)
    }
}

pub fn done(status: u32, meseg_base_mib: u16) -> Result<(), ServiceError> {
    let dev = heci1();
    dev.write32(PCI_ME_H_GS, boot::encode_pci_did(status, meseg_base_mib));
    if matches!(status, 1 | 2) {
        return Ok(());
    }
    if !fstart_arch::x86::wait_us(boot::LEGACY_POLL_US, || {
        HFS::BIOS_MSG_ACK.read(dev.read32(PCI_ME_HFS)) != 0
    }) {
        fstart_log::error!("ME: no DRAM Init Done acknowledgement");
        return Ok(());
    }
    let raw = dev.read32(PCI_ME_HFS);
    match HFS::ACK_DATA.read(raw) {
        1 | 2 | 6 => boot::DidAction::from_hfs(raw).execute(set_global_reset),
        7 => {}
        action => fstart_log::warn!("ME: ignoring requested BIOS action {}", action),
    }
    Ok(())
}

pub(super) fn is_disabled_mode() -> bool {
    let dev = heci1();
    dev.is_present() && status::is_disabled_mode(dev.read32(PCI_ME_HFS))
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ufmt::derive::uDebug)]
pub(super) enum MbpOutcome {
    #[default]
    Pending,
    DeferredMe9,
    FinalizedMe10Ack,
    FinalizedMe10NoAck,
    Failed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum WptMode {
    Ack,
    NoAck,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum MbpFlow {
    DeferredMe9,
    Me10(WptMode),
}

pub(super) fn mbp(icc_clock_disable: u32, pch_gen: PchGen) -> MbpOutcome {
    let dev = heci1();
    let hfs = dev.read32(PCI_ME_HFS);
    // SAFETY: MEI BAR0 was assigned by the PCI allocator.
    let Ok(mut transport) = (unsafe { bind_legacy_mmio(dev, Budgets::LEGACY_1S) }) else {
        if dev.is_present() {
            dev.write32(H_GS2, MBP_GIVE_UP);
        }
        fstart_log::warn!("ME MBP: no MEI BAR");
        return MbpOutcome::Failed;
    };
    log_status(hfs, dev.read32(PCI_ME_GMES));
    if status::is_disabled_mode(hfs) {
        fstart_log::info!("ME disabled (HFS={:#x}), skipping MBP", hfs);
        return MbpOutcome::Failed;
    }
    if is_normal(hfs) && HFS::ERROR_CODE.read(hfs) == 0 {
        extend_valid(dev);
    }
    let mut delay = fstart_arch::x86::Udelay;
    let flow = match consume(dev, &mut transport, pch_gen, &mut delay) {
        Ok(flow) => flow,
        Err(e) => {
            fstart_log::warn!("ME: giving up MBP: {:?}", e);
            dev.write32(H_GS2, MBP_GIVE_UP);
            transport.force_reset_host();
            return MbpOutcome::Failed;
        }
    };
    if icc_clock_disable != 0 {
        use zerocopy::IntoBytes;
        let msg = [0x0003_0000u32, 3, 0, 12, 0, 0, icc_clock_disable, 1];
        if let Err(e) = transport.send_parts(
            &[msg[..5].as_bytes(), msg[5..].as_bytes()],
            0,
            CLIENT_ICC,
            &mut delay,
        ) {
            fstart_log::warn!(
                "ME ICC SET CLOCK ENABLES mask {:#x}: {:?}",
                icc_clock_disable,
                ServiceError::from(e)
            );
        }
    }
    match flow {
        MbpFlow::DeferredMe9 => MbpOutcome::DeferredMe9,
        MbpFlow::Me10(mode) => {
            if is_normal(dev.read32(PCI_ME_HFS)) {
                finalize_wpt(&mut transport, mode, &mut delay)
            } else {
                MbpOutcome::Failed
            }
        }
    }
}

fn wait_mbp_cleared(dev: EcamDevice) -> Result<(), ServiceError> {
    if fstart_arch::x86::wait_us(boot::LEGACY_POLL_US, || {
        GMES::MBP_CLEARED.is_set(dev.read32(PCI_ME_GMES))
    }) {
        Ok(())
    } else {
        fstart_log::warn!("ME: MBP clear timeout, HFS2={:#x}", dev.read32(PCI_ME_GMES));
        Err(ServiceError::Timeout)
    }
}

fn consume(
    dev: EcamDevice,
    transport: &mut MmioTransport,
    pch_gen: PchGen,
    delay: &mut impl DelayNs,
) -> Result<MbpFlow, ServiceError> {
    // Check MBP_READY before waiting on MEI CSR ready so disabled/AltDisableBit
    // ME doesn't stall boot for the full MEI timeout.
    if !GMES::MBP_READY.is_set(dev.read32(PCI_ME_GMES)) {
        return Err(ServiceError::NoDevice);
    }
    transport.initialize_host_first(delay)?;
    transport.read_raw_fifo(|avail, read| {
        mbp::drain_raw_stream(avail, StreamMatch::Exact, read, |_, _| {})
    })??;
    if pch_gen.is_wpt() {
        if !transport.host_ring_empty()? {
            transport.signal_host_ig_clear_reset();
            wait_mbp_cleared(dev)?;
            Ok(MbpFlow::Me10(WptMode::Ack))
        } else {
            Ok(MbpFlow::Me10(WptMode::NoAck))
        }
    } else {
        transport.signal_host_ig();
        Ok(MbpFlow::DeferredMe9)
    }
}

fn finalize_wpt(t: &mut MmioTransport, mode: WptMode, delay: &mut impl DelayNs) -> MbpOutcome {
    match mode {
        WptMode::NoAck => {
            use zerocopy::IntoBytes;
            let lock_hdr = MkhiHeader::request(mkhi::GROUP_HMRFPO, mkhi::CMD_HMRFPO_LOCK_NOACK);
            let lock_ok = t
                .ensure_legacy_ready(delay)
                .and_then(|()| t.send(lock_hdr.as_bytes(), 0, CLIENT_MKHI, delay))
                .map_err(ServiceError::from)
                .inspect_err(|e| fstart_log::warn!("ME10 HMRFPO LOCK NOACK send: {:?}", e))
                .is_ok();
            let eop_hdr = MkhiHeader::request(mkhi::GROUP_GEN, mkhi::CMD_END_OF_POST_NOACK);
            let eop_ok = t
                .ensure_legacy_ready(delay)
                .and_then(|()| t.send(eop_hdr.as_bytes(), 0, CLIENT_MKHI, delay))
                .map_err(ServiceError::from)
                .inspect_err(|e| fstart_log::warn!("ME10 EOP NOACK send: {:?}", e))
                .is_ok();
            t.force_reset_host();
            if lock_ok && eop_ok {
                MbpOutcome::FinalizedMe10NoAck
            } else {
                MbpOutcome::Failed
            }
        }
        WptMode::Ack => {
            let mut lock_resp = [0u8; 4];
            let lock_ok = t
                .ensure_legacy_ready(delay)
                .map_err(ServiceError::from)
                .and_then(|()| {
                    Ok(mkhi::exchange_exact(
                        t,
                        mkhi::GROUP_HMRFPO,
                        mkhi::CMD_HMRFPO_LOCK,
                        &[],
                        &mut lock_resp,
                        delay,
                    )?)
                })
                .inspect_err(|e| fstart_log::warn!("ME10 HMRFPO LOCK failed: {:?}", e))
                .is_ok();
            let eop_ok = t
                .ensure_legacy_ready(delay)
                .map_err(ServiceError::from)
                .and_then(|()| end_of_post(t, delay))
                .inspect_err(|e| fstart_log::warn!("ME10 EOP incomplete: {:?}", e))
                .is_ok();
            if lock_ok && eop_ok {
                MbpOutcome::FinalizedMe10Ack
            } else {
                MbpOutcome::Failed
            }
        }
    }
}

pub(super) fn hide() {
    disable_pci_decode(heci1());
    let rcba = rcba_regs();
    rcba.fd2().modify(FD2::MEI1::SET);
    if !rcba.fd2().is_set(FD2::MEI1) {
        fstart_log::warn!("ME9: FD2.MEI1 did not latch");
    }
}

pub(super) fn finalize(disable: bool, pch_gen: PchGen, mbp_outcome: MbpOutcome) {
    let dev = heci1();
    if !dev.is_present() {
        return;
    }
    let status = dev.read32(PCI_ME_HFS);
    if status::is_disabled_mode(status) {
        finalize_mode(status, disable, || Ok(()), hide);
        return;
    }
    if pch_gen.is_wpt() {
        if !matches!(
            mbp_outcome,
            MbpOutcome::FinalizedMe10Ack | MbpOutcome::FinalizedMe10NoAck
        ) {
            fstart_log::warn!(
                "ME10 finalize: early MBP/EOP phase did not complete ({:?})",
                mbp_outcome
            );
        }
        if disable {
            hide();
        }
        return;
    }
    // SAFETY: MEI BAR0 was assigned by the PCI allocator.
    let Ok(mut t) = (unsafe { bind_legacy_mmio(dev, Budgets::LEGACY_1S) }) else {
        fstart_log::warn!("ME9 EOP: no MEI BAR");
        return;
    };
    let mut delay = fstart_arch::x86::Udelay;
    let gave_up = wait_mbp_cleared(dev).is_err();
    if gave_up {
        dev.write32(H_GS2, MBP_GIVE_UP);
    }
    finalize_mode(
        dev.read32(PCI_ME_HFS),
        disable,
        || {
            if gave_up {
                t.reset_legacy(&mut delay)?;
            } else {
                t.ensure_legacy_ready(&mut delay)?;
            }
            end_of_post(&mut t, &mut delay)
        },
        hide,
    );
}

fn finalize_mode(
    status: u32,
    disable: bool,
    eop: impl FnOnce() -> Result<(), ServiceError>,
    hide: impl FnOnce(),
) {
    if status::is_disabled_mode(status) {
        fstart_log::info!("ME9 disabled (HFS={:#x}), hiding MEI", status);
        hide();
        return;
    }
    if !is_normal(status) {
        fstart_log::info!("ME9 EOP omitted: HFS={:#x}", status);
        return;
    }
    if let Err(e) = eop() {
        fstart_log::warn!("ME9 EOP incomplete: {:?}", e);
    }
    if disable {
        hide();
    }
}

fn end_of_post(t: &mut MmioTransport, delay: &mut impl DelayNs) -> Result<(), ServiceError> {
    let reply = mkhi::send_eop(t, delay).map_err(|e| {
        let err = ServiceError::from(e);
        fstart_log::warn!("ME9 EOP failed: {:?}", err);
        err
    })?;
    let code = match reply {
        EopReply::Continue => 0u32,
        // LPT reports action 1; unlike DID/ME8, this is not a reset request.
        EopReply::Action1 => 1u32,
    };
    fstart_log::info!("ME9 EOP: action {}", code);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recovery_drains_payload_but_does_not_send_eop() {
        assert!(!is_normal(2));
        assert!(is_normal(5 | (1 << 12)));
        let trace = core::cell::RefCell::new(alloc::vec::Vec::new());
        finalize_mode(
            5,
            true,
            || {
                trace.borrow_mut().push("EOP");
                Err(ServiceError::Timeout)
            },
            || trace.borrow_mut().push("FD2"),
        );
        finalize_mode(2, true, || unreachable!(), || unreachable!());
        assert_eq!(*trace.borrow(), ["EOP", "FD2"]);
        let hidden = core::cell::Cell::new(false);
        finalize_mode(0x1e02_0191, false, || unreachable!(), || hidden.set(true));
        assert!(hidden.get());
    }
}
