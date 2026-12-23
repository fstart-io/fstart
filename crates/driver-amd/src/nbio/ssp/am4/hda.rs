//! The temporary HDA aperture of AmdNbioBaseSspPei
//! a67a75d2-ccce-49c1-1bcd-61c310527e89 (0x09e19a2e).

use embedded_hal::delay::DelayNs;
use fstart_core::mmio::MmioWindow;
use fstart_driver_hda::{CodecMask, HdaController};
use fstart_pci::{ConfigRegionAccess, PCI_BRIDGE_BUSES, PCI_CMD_BUS_MASTER, PCI_CMD_MEMORY};
use tock_registers::{
    interfaces::{ReadWriteable, Readable, Writeable},
    register_bitfields,
};

use super::Nbio;
pub use fstart_driver_hda::VerbStream;

/// The temporary route has 1 MiB granularity at the internal bridge.
pub const HDA_APERTURE: u32 = 1 << 20;
const HDA_FUNCTION_ID: u32 = 0x1054_4000;
const HDA_COMMAND: u32 = 0x1054_4004;
const HDA_BAR: u32 = 0x1054_4010;
const HDA_BRIDGE_COMMAND: u32 = 0x1050_0004;
const HDA_BRIDGE_BUSES: u32 = 0x1050_0018;
const HDA_BRIDGE_MEMORY: u32 = 0x1050_0020;
const COMMAND_DECODE: u32 = (PCI_CMD_BUS_MASTER | PCI_CMD_MEMORY) as u32;

register_bitfields![u32,
    /// Type 1 memory base/limit at config offset 0x20, 32 bits.
    BRIDGE_APERTURE [
        BASE OFFSET(4) NUMBITS(12) [],
        LIMIT OFFSET(20) NUMBITS(12) []
    ],
    /// HDA's BAR0 at config offset 0x10, 32 bits.
    HDA_BAR_BITS [
        BASE OFFSET(4) NUMBITS(28) []
    ]
];

/// Open the internal bridge and HDA BAR for codec initialization, then
/// restore the configuration before PCI enumeration. `None` means the
/// function was absent or the temporary route could not be established.
///
/// # Safety
/// `window` is a reserved, UC-mapped, 1 MiB window below 4 GiB routed to the
/// AM4 NBIO. `temporary_bus` is an unused PCI bus at this PEI phase. The
/// caller owns this bridge and HDA function, which have no DMA in flight.
pub unsafe fn initialize_hda<P: ConfigRegionAccess + Clone>(
    nbio: &Nbio<P>,
    window: MmioWindow,
    temporary_bus: u8,
    verbs: &[VerbStream],
    delay: &mut impl DelayNs,
) -> Option<u8> {
    let base = u32::try_from(window.base()).ok()?;
    if window.size() != HDA_APERTURE {
        return None;
    }
    let hda = HdaController::new(window)?;
    with_hda_bar(nbio, base, temporary_bus, || {
        hda.exit_reset(delay).ok()?;
        // 0x09e1ceb5 reads STATESTS[3:0] after releasing CRST. Keep MSI's
        // four-codec probe without its immediate-command busy polling.
        // All ones: nothing decodes the window.
        let status = Some(window.read16(0x0e)).filter(|&status| status != u16::MAX)?;
        Some(hda.program_streams(verbs, CodecMask::new(status & 0x0f), delay))
    })
    .flatten()
}

pub(super) fn with_hda_bar<P: ConfigRegionAccess + Clone, T>(
    nbio: &Nbio<P>,
    base: u32,
    temporary_bus: u8,
    operation: impl FnOnce() -> T,
) -> Option<T> {
    if base == 0
        || !base.is_multiple_of(HDA_APERTURE)
        || temporary_bus <= nbio.bus()
        || nbio
            .read32(nbio.at(HDA_FUNCTION_ID))
            .is_none_or(|id| id == u32::MAX)
    {
        return None;
    }
    let bar = nbio.reg_at::<HDA_BAR_BITS::Register>(nbio.at(HDA_BAR));
    let cmd = nbio.reg_at::<()>(nbio.at(HDA_COMMAND));
    let bridge = nbio.reg_at::<()>(nbio.at(HDA_BRIDGE_COMMAND));
    let buses = nbio.reg_at::<PCI_BRIDGE_BUSES::Register>(nbio.at(HDA_BRIDGE_BUSES));
    let memory = nbio.reg_at::<BRIDGE_APERTURE::Register>(nbio.at(HDA_BRIDGE_MEMORY));
    let original_bar = bar.get();
    // PCI Status shares the dword and is W1C. Save only PCI Command.
    let original_cmd = cmd.get() & 0xffff;
    let original_bridge = bridge.get() & 0xffff;
    if original_cmd & COMMAND_DECODE != 0 {
        // Never size a BAR with memory decoding or bus mastering active.
        return None;
    }
    let original_buses = buses.get();
    let original_memory = memory.get();

    bar.set(u32::MAX);
    let size = (bar.get() & !0x0f).wrapping_neg();
    if size == 0 || size > HDA_APERTURE {
        bar.set(original_bar);
        return None;
    }
    let new_bar = HDA_BAR_BITS::BASE.val(base >> 4);
    bar.write(new_bar);
    let boundary = base >> 20;
    memory.write(BRIDGE_APERTURE::BASE.val(boundary) + BRIDGE_APERTURE::LIMIT.val(boundary));
    buses.modify(
        PCI_BRIDGE_BUSES::SECONDARY.val(temporary_bus.into())
            + PCI_BRIDGE_BUSES::SUBORDINATE.val(temporary_bus.into()),
    );
    bridge.set(original_bridge | COMMAND_DECODE);
    cmd.set(original_cmd | COMMAND_DECODE);
    let result = if bar.matches_all(new_bar)
        && cmd.get() & COMMAND_DECODE == COMMAND_DECODE
        && bridge.get() & COMMAND_DECODE == COMMAND_DECODE
    {
        Some(operation())
    } else {
        None
    };
    cmd.set(original_cmd);
    bar.set(original_bar);
    bridge.set(original_bridge);
    buses.set(original_buses);
    memory.set(original_memory);
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{cpu::Silicon, df::ssp::AM4_NBIO_INDEX, nbio::nbio_tests::nbio};

    #[test]
    fn boot1_hda_aperture_is_open_only_around_codec_access() {
        let (model, n) = nbio(Silicon::Vmr, AM4_NBIO_INDEX, 0);
        let expected: std::vec::Vec<_> = include_str!("../fixtures/v5950-hda-aperture.txt")
            .lines()
            .filter(|line| !line.starts_with('#'))
            .map(|line| {
                let (addr, value) = line.split_once(' ').unwrap();
                (
                    0,
                    u32::from_str_radix(addr, 16).unwrap(),
                    u32::from_str_radix(value, 16).unwrap(),
                )
            })
            .collect();
        let access = with_hda_bar(&n, 0xfd10_0000, 10, || {
            let state = model.0.borrow();
            assert_eq!(state.log.as_slice(), &expected[..6]);
        });
        assert_eq!(access, Some(()));
        assert_eq!(model.0.borrow().log, expected);
    }
}
