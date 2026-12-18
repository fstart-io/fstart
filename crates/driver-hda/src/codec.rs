// SPDX-License-Identifier: MIT OR Apache-2.0
//! Codec programs whose reset, subsystem and tuning commands must stay in order.
use super::{Command, GCTL, HdaController, STATESTS, deliver, hda_get_param};
use fstart_core::services::{Timer, poll_until};
use tock_registers::interfaces::{ReadWriteable, Readable, Writeable};

#[derive(Debug, Clone, Copy)]
pub struct CodecTable {
    pub vendor_id: u32,
    /// Complete verb stream at codec address zero. Discovery selects the SDIN.
    pub verbs: &'static [u32],
}

impl CodecTable {
    fn verbs(&self, addr: u8) -> impl Iterator<Item = u32> + '_ {
        self.verbs
            .iter()
            .map(move |verb| (u32::from(addr) << 28) | (verb & 0x0fff_ffff))
    }
}

/// Reset a four-SDIN link without touching GCAP, then load matching codecs.
///
/// # Safety
/// `base` must be the mapped, enabled HDA BAR0, exclusively owned by the caller.
pub unsafe fn init_controller(base: u64, codecs: &[CodecTable], timer: &impl Timer) -> u8 {
    let controller = HdaController::new(base as usize);
    let regs = controller.regs();
    regs.control.modify(GCTL::CRST::CLEAR);
    if poll_until(timer, 10_000, || {
        (!regs.control.is_set(GCTL::CRST)).then_some(())
    })
    .is_none()
    {
        fstart_log::warn!("hda: controller did not enter reset");
        return 0;
    }
    timer.delay_us(100);
    regs.codec_status.write(STATESTS::CODECS.val(0xf));
    regs.control.modify(GCTL::CRST::SET);
    if poll_until(timer, 10_000, || {
        regs.control.is_set(GCTL::CRST).then_some(())
    })
    .is_none()
    {
        fstart_log::warn!("hda: controller did not exit reset");
        return 0;
    }
    timer.delay_us(1_000);
    let mask = regs.codec_status.read(STATESTS::CODECS);
    let send = |verb| controller.immediate_command(verb, Command::SeparateAck(timer));
    let mut programmed = 0;
    for addr in 0..4 {
        if mask & (1 << addr) == 0 {
            continue;
        }
        let Ok(id) = send(hda_get_param(addr.into(), 0, 0)) else {
            fstart_log::warn!("hda: codec #{} did not answer vendor ID", addr);
            continue;
        };
        if let Some(table) = codecs.iter().find(|table| table.vendor_id == id)
            && deliver(table.verbs(addr), |verb| send(verb).is_ok())
        {
            programmed += 1;
            fstart_log::info!(
                "hda: codec #{} ({:#x}) programmed, {} verbs",
                addr,
                id,
                table.verbs.len() as u32
            );
        }
    }
    programmed
}
