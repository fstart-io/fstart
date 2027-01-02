//! Shared ICH8/ICH9 southbridge helpers: IFD SPIBAR descriptor inspection,
//! PCIe root-port slot/ASPM setup, PCI-to-PCI bridge init, SATA tuning, and
//! legacy DMA.

use fstart_core::indexed::Indexed;
use fstart_core::memory::{FlashLayout, IntelIfdFlashLayout, IntelIfdRegion};
use fstart_core::mmio::{MmioReadOnly, MmioReadWrite, MmioRegister, MmioWindow};
use fstart_core::services::{FirmwareImage, FirmwareWindow, ServiceError};
use fstart_pci::ecam;
use fstart_pci::{PCI_COMMAND_BITS, PCI_EXPRESS_CAPABILITIES, PciType0Config, PciType1Config};
use tock_registers::interfaces::{ReadWriteable, Readable, Writeable};
use tock_registers::{LocalRegisterCopy, RegisterLongName, register_bitfields, register_structs};

use super::PciePowerLimit;
use super::hda::{CodecMask, HdaConfig, HdaController};
use super::lpc::IoTrapConfig;
use super::pmio_ich as pmio;
use super::smbus::I801SmBus;
use fstart_arch::x86::Udelay;

register_bitfields! [u32,
    /// ICH8/9 RCBA 0x3404, 32-bit HPET configuration.
    pub HPTC [
        ADDRESS_SELECT OFFSET(0) NUMBITS(2) [],
        ENABLE OFFSET(7) NUMBITS(1) []
    ],
    /// ICH8/9 RCBA 0x0234, 32-bit DMI control.
    pub DMIC [
        VIRTUAL_CHANNEL_ENABLE OFFSET(0) NUMBITS(2) []
    ],
    /// ICH8/9 RCBA 0x38c0, 32-bit SPI dynamic clock gating.
    pub SPI_CLOCK_GATING [
        ENABLE OFFSET(0) NUMBITS(3) []
    ],
    /// ICH8/9 RCBA 0x341c, 32-bit clock gating control.
    pub CG [
        PCIE_DMI OFFSET(0) NUMBITS(5) [],
        PCI OFFSET(16) NUMBITS(1) [],
        SATA_HIGH OFFSET(17) NUMBITS(2) [],
        EHCI OFFSET(19) NUMBITS(1) [],
        EHCI_STATIC OFFSET(20) NUMBITS(1) [],
        HDA_STATIC OFFSET(21) NUMBITS(1) [],
        HDA OFFSET(22) NUMBITS(1) [],
        LAN_STATIC OFFSET(23) NUMBITS(1) [],
        SATA_LOW OFFSET(24) NUMBITS(4) [],
        UHCI OFFSET(28) NUMBITS(2) [],
        LPC OFFSET(31) NUMBITS(1) []
    ]
];

register_bitfields! [u8,
    /// ICH8/9 RCBA 0x31ff, 8-bit other interrupt control.
    pub OIC_REG [
        AEN OFFSET(0) NUMBITS(1) [],
        OAEN OFFSET(1) NUMBITS(1) []
    ]
];

register_bitfields! [u16,
    /// ICH8/9 LPC PCI 0x82, 16-bit fixed I/O decode enables.
    LPC_EN [
        COMA OFFSET(0) NUMBITS(1) [],
        COMB OFFSET(1) NUMBITS(1) [],
        LPT OFFSET(2) NUMBITS(1) [],
        FDD OFFSET(3) NUMBITS(1) [],
        GAME OFFSET(8) NUMBITS(2) [],
        KBC OFFSET(10) NUMBITS(1) [],
        MC OFFSET(11) NUMBITS(1) [],
        CNF1 OFFSET(12) NUMBITS(1) [],
        CNF2 OFFSET(13) NUMBITS(1) []
    ]
];

register_structs! {
    /// ICH8/9 LPC PCI decode registers, starting at 0x80.
    pub LpcDecodeRegs {
        (0x00 => fixed: MmioReadWrite<u16>),
        (0x02 => enable: MmioReadWrite<u16, LPC_EN::Register>),
        (0x04 => generic: [MmioReadWrite<u32>; 4]),
        (0x14 => @END),
    }
}

pub(crate) enum LpcEnable {
    Ich8,
    Ich9,
}

impl LpcDecodeRegs {
    pub(crate) fn program(&self, config: &super::lpc::LpcDecodeConfig, chipset: LpcEnable) {
        let mut enable = LPC_EN::CNF2::SET
            + LPC_EN::CNF1::SET
            + LPC_EN::MC::SET
            + LPC_EN::KBC::SET
            + LPC_EN::COMB::SET
            + LPC_EN::COMA::SET;
        if matches!(chipset, LpcEnable::Ich9) {
            enable += LPC_EN::GAME.val(3);
        }
        if config.fixed_io.lpt.is_some() {
            enable += LPC_EN::LPT::SET;
        }
        if config.fixed_io.fdd.is_some() {
            enable += LPC_EN::FDD::SET;
        }
        self.fixed.set(config.fixed_io.encode());
        self.enable.write(enable);
        let ranges = config.generic_io.as_slice();
        for (index, reg) in self.generic.iter().enumerate() {
            reg.set(
                ranges
                    .get(index)
                    .and_then(|range| range.encode())
                    .unwrap_or(0),
            );
        }
    }
}

pub(crate) fn enable_ioapic(oic: &MmioReadWrite<u8, OIC_REG::Register>) {
    oic.write(OIC_REG::AEN::SET + OIC_REG::OAEN::SET);
    let _ = oic.get();
}

/// Lock the write-once size of the I/O APIC's redirection table.
pub(crate) fn lock_ioapic() {
    // SAFETY: `enable_ioapic` decodes the I/O APIC here, and the BSP owns it.
    unsafe { fstart_arch::x86::ioapic::IoApic::new(0xfec0_0000) }.lock_redirection_entries();
}

pub(crate) fn enable_hpet(hptc: &MmioReadWrite<u32, HPTC::Register>) {
    hptc.modify(HPTC::ENABLE::SET + HPTC::ADDRESS_SELECT.val(0));
    let _ = hptc.get();
    // SAFETY: HPTC address select zero decodes the UC HPET block here.
    unsafe { fstart_arch::x86::hpet::Hpet::new(0xfed0_0000) }.enable();
}

pub(crate) fn enable_clock_gating(
    dmic: &MmioReadWrite<u32, DMIC::Register>,
    cg: &MmioReadWrite<u32, CG::Register>,
    spi: &MmioReadWrite<u32, SPI_CLOCK_GATING::Register>,
    hda_ehci_static: bool,
) {
    dmic.modify(DMIC::VIRTUAL_CHANNEL_ENABLE.val(3));
    cg.modify(
        CG::LPC::SET
            + CG::UHCI.val(3)
            + CG::SATA_LOW.val(15)
            + CG::LAN_STATIC::SET
            + CG::HDA::SET
            + CG::HDA_STATIC.val(hda_ehci_static.into())
            + CG::EHCI_STATIC.val(hda_ehci_static.into())
            + CG::EHCI::SET
            + CG::SATA_HIGH.val(3)
            + CG::PCI::SET
            + CG::PCIE_DMI.val(31),
    );
    spi.modify(SPI_CLOCK_GATING::ENABLE.val(7));
}

/// ICH PCIe root-port PCI device number (`D28:F0..F5`).
const PCIE_DEV: u8 = 0x1c;
/// ICH PCI-to-PCI bridge PCI device/function (`D30:F0`).
const PCI_BRIDGE_DEV: u8 = 0x1e;
const PCI_BRIDGE_FUNC: u8 = 0;

/// PCIe root-port config offsets (`D28:Fx`).
const D28FX_XCAP: u16 = 0x42;
const D28FX_LCAP: u16 = 0x4c;
const D28FX_SLCAP: u16 = 0x54;

/// PCI-to-PCI bridge secondary master latency timer (`D30:F0` offset `0x1b`).
const D30F0_SMLT: u16 = 0x1b;

/// Shift for 4 KiB-granular FREG base/limit fields.
const SPI_FREG_SHIFT: u32 = 12;

register_bitfields![u32,
    /// ICH SPIBAR Hardware Sequencing Flash Status (`HSFS`, 16-bit at offset `0x04`,
    /// adjacent to 16-bit `HSFC` at `0x06`, read as a 32-bit word).
    SPI_HSFS [
        /// Flash Descriptor Valid (`FDV`, bit 14).
        DESCRIPTOR_VALID OFFSET(14) NUMBITS(1) []
    ],
    /// Intel Flash Descriptor `FLMAP0` (descriptor offset `0x04`, 32-bit).
    SPI_FLMAP0 [
        /// Number of flash components minus one (`NC`, bits 9:8).
        COMPONENTS OFFSET(8) NUMBITS(2) []
    ],
    /// Intel Flash Descriptor `FLCOMP` (component section offset `0x00`, 32-bit).
    SPI_FLCOMP [
        /// Component 0 density encoding (`1 << (19 + val)` bytes, bits 2:0).
        DENSITY0 OFFSET(0) NUMBITS(3) [],
        /// Component 1 density encoding (`1 << (19 + val)` bytes, bits 5:3).
        DENSITY1 OFFSET(3) NUMBITS(3) []
    ],
    /// ICH SPIBAR Flash Region `FREG0..4` (offsets `0x54..=0x64`, 32-bit).
    SPI_FREG [
        /// Region base in 4 KiB units (bits 12:0).
        BASE OFFSET(0) NUMBITS(13) [],
        /// Region limit (inclusive) in 4 KiB units (bits 28:16).
        LIMIT OFFSET(16) NUMBITS(13) []
    ],
    /// PCIe Slot Capabilities (`D28:Fx` offset `0x54`, 32-bit).
    PCIE_SLCAP [
        /// Slot Power Limit Value (bits 14:7).
        POWER_LIMIT_VALUE OFFSET(7) NUMBITS(8) [],
        /// Slot Power Limit Scale (bits 16:15).
        POWER_LIMIT_SCALE OFFSET(15) NUMBITS(2) [],
        /// Physical Slot Number (bits 31:19).
        PHYSICAL_SLOT_NUMBER OFFSET(19) NUMBITS(13) []
    ]
];

register_structs! {
    /// ICH8/ICH9 SPIBAR descriptor-inspection registers.
    IchSpiDescRegs {
        (0x00 => _res0: [u8; 0x04]),
        /// Hardware Sequencing Flash Status/Control (`HSFS`/`HSFC`, offset `0x04`, 32-bit).
        (0x04 => hsfs: MmioReadOnly<u32, SPI_HSFS::Register>),
        (0x08 => _res1: [u8; 0x4c]),
        /// Flash Region 0..4 registers (offsets `0x54..=0x64`, 5 × 32-bit).
        (0x54 => freg: [MmioReadOnly<u32, SPI_FREG::Register>; 5]),
        (0x68 => _res2: [u8; 0x48]),
        /// Flash Descriptor Observability Control (offset `0xb0`, 32-bit).
        (0xb0 => fdoc: MmioReadWrite<u32>),
        /// Flash Descriptor Observability Data (offset `0xb4`, 32-bit).
        (0xb4 => fdod: MmioReadOnly<u32>),
        (0xb8 => @END),
    }
}

/// Read one 32-bit word from the Intel Flash Descriptor via `FDOC`/`FDOD`.
#[inline]
fn spi_descriptor_word(regs: &IchSpiDescRegs, fdoc: u32) -> u32 {
    regs.fdoc.set(fdoc);
    regs.fdod.get()
}

/// Decode total SPI flash component size from `FLMAP0` + `FLCOMP`.
fn spi_flash_component_size(regs: &IchSpiDescRegs) -> u32 {
    // Match coreboot southbridge/intel/common/spi.c: observe descriptor
    // component section 0 (FDOC=0x1000) and decode density fields.
    let flmap0 = LocalRegisterCopy::<u32, SPI_FLMAP0::Register>::new(spi_descriptor_word(regs, 4));
    let flcomp =
        LocalRegisterCopy::<u32, SPI_FLCOMP::Register>::new(spi_descriptor_word(regs, 0x1000));
    let mut size = 1u32 << (19 + flcomp.read(SPI_FLCOMP::DENSITY0));
    if flmap0.read(SPI_FLMAP0::COMPONENTS) != 0 {
        size = size.saturating_add(1u32 << (19 + flcomp.read(SPI_FLCOMP::DENSITY1)));
    }
    size
}

/// Decode `(offset, size)` in bytes for `FREG[index]` (ICH8/ICH9 implement FREG0..4).
fn spi_ifd_region(regs: &IchSpiDescRegs, index: usize) -> (u32, u32) {
    let Some(freg) = regs.freg.get(index) else {
        return (0, 0);
    };
    let reg = LocalRegisterCopy::<u32, SPI_FREG::Register>::new(freg.get());
    let base = reg.read(SPI_FREG::BASE) << SPI_FREG_SHIFT;
    let limit = reg.read(SPI_FREG::LIMIT) << SPI_FREG_SHIFT;
    if limit < base {
        return (0, 0);
    }
    (base, limit + (1 << SPI_FREG_SHIFT) - base)
}

/// Verify that the hardware SPI flash descriptor at `spibar_base` matches the
/// board's build-time [`IntelIfdFlashLayout`].
///
/// # Safety
///
/// `spibar_base` must point to a 4-byte-aligned, mapped ICH8/ICH9 SPIBAR
/// register block, and callers must serialize access to the `FDOC`/`FDOD`
/// selector pair.
pub(crate) unsafe fn verify_ifd_flash_layout(
    spibar_base: usize,
    label: &str,
    expected: &IntelIfdFlashLayout,
) -> Result<(), ServiceError> {
    // SAFETY: caller guarantees `spibar_base` is a mapped ICH SPIBAR block.
    let regs = unsafe { &*(spibar_base as *const IchSpiDescRegs) };
    if !regs.hsfs.is_set(SPI_HSFS::DESCRIPTOR_VALID) {
        fstart_log::error!("{}: SPI descriptor valid bit is clear", label);
        return Err(ServiceError::HardwareError);
    }

    let runtime_size = spi_flash_component_size(regs);
    if runtime_size != expected.size() {
        fstart_log::error!(
            "{}: SPI flash size mismatch: configured={:#x} runtime={:#x}",
            label,
            expected.size(),
            runtime_size
        );
        return Err(ServiceError::HardwareError);
    }

    for region in expected.regions.as_slice() {
        let Some(index) = region.kind.flreg_index() else {
            continue;
        };
        let (runtime_offset, runtime_size) = spi_ifd_region(regs, index);
        if runtime_offset != region.offset || runtime_size != region.size {
            fstart_log::error!(
                "{}: SPI {} region mismatch: configured off={:#x} size={:#x} runtime off={:#x} size={:#x}",
                label,
                region.kind.as_str(),
                region.offset,
                region.size,
                runtime_offset,
                runtime_size
            );
            return Err(ServiceError::HardwareError);
        }
    }

    if let Some(bios) = expected.bios_region() {
        let expected_host_base = expected.base() + u64::from(bios.offset);
        let runtime_host_base = 0x1_0000_0000u64 - u64::from(bios.size);
        if expected_host_base != runtime_host_base {
            fstart_log::error!(
                "{}: BIOS host window mismatch: configured={:#x} runtime={:#x}",
                label,
                expected_host_base,
                runtime_host_base
            );
            return Err(ServiceError::HardwareError);
        }
    }

    fstart_log::info!("{}: SPI descriptor matches board flash_layout", label);
    Ok(())
}

/// Compare the flash descriptor at `spibar_base` against `expected`.
///
/// # Safety
///
/// `spibar_base` must point to a mapped ICH8/ICH9 SPIBAR register block.
pub(crate) unsafe fn verify_flash_layout(
    spibar_base: usize,
    label: &str,
    expected: &FlashLayout,
) -> Result<(), ServiceError> {
    match expected {
        // SAFETY: forwarded from caller.
        FlashLayout::IntelIfd(layout) => unsafe {
            verify_ifd_flash_layout(spibar_base, label, layout)
        },
        FlashLayout::X86Legacy(_) => Err(ServiceError::NotSupported),
    }
}

/// Build the top-aligned 4 GiB BIOS [`FirmwareImage`] from the hardware SPI
/// descriptor at `spibar_base`.
///
/// # Safety
///
/// `spibar_base` must point to a mapped ICH8/ICH9 SPIBAR register block.
pub(crate) unsafe fn ifd_firmware_image(
    spibar_base: usize,
    label: &str,
) -> Result<FirmwareImage, ServiceError> {
    // SAFETY: caller guarantees `spibar_base` is a mapped ICH SPIBAR block.
    let regs = unsafe { &*(spibar_base as *const IchSpiDescRegs) };
    if !regs.hsfs.is_set(SPI_HSFS::DESCRIPTOR_VALID) {
        fstart_log::error!("{}: SPI descriptor valid bit is clear", label);
        return Err(ServiceError::HardwareError);
    }

    let (_bios_offset, bios_size) = spi_ifd_region(
        regs,
        IntelIfdRegion::Bios
            .flreg_index()
            .ok_or(ServiceError::HardwareError)?,
    );
    if bios_size == 0 {
        fstart_log::error!("{}: SPI descriptor has no BIOS region", label);
        return Err(ServiceError::HardwareError);
    }

    // ICH8/ICH9 expose the BIOS region top-aligned below 4 GiB regardless of
    // where it sits in the physical SPI descriptor. The boot firmware image
    // is the BIOS region, so expose it as logical offset 0.
    let mut image = FirmwareImage::EMPTY;
    image.size = u64::from(bios_size);
    image.windows[0] = FirmwareWindow::new(
        0,
        0x1_0000_0000u64 - u64::from(bios_size),
        u64::from(bios_size),
    );
    image.window_count = 1;
    Ok(image)
}

/// Program `XCAP.SlotImplemented` and `SLCAP` power limits on ICH8/ICH9 PCIe
/// root ports (`D28:F0..F5`).
pub(crate) fn configure_pcie_slots(pcie_slots: &[bool; 6], power_limits: &[PciePowerLimit; 6]) {
    let mut slot_number = 1u32;
    for func in 0usize..6 {
        let port = ecam::EcamDevice::new(0, PCIE_DEV, func as u8);
        if port.read16(0) == 0xffff {
            continue;
        }
        // XCAP is a word at 0x42. Coreboot's config32(0x42) rounds down to
        // 0x40; copying it would modify the capability header.
        let mut capabilities = LocalRegisterCopy::<u16, PCI_EXPRESS_CAPABILITIES::Register>::new(
            port.read16(D28FX_XCAP),
        );
        capabilities
            .modify(PCI_EXPRESS_CAPABILITIES::SLOT_IMPLEMENTED.val(pcie_slots[func].into()));
        port.write16(D28FX_XCAP, capabilities.get());
        if pcie_slots[func] {
            let limit = power_limits[func];
            let mut slcap =
                LocalRegisterCopy::<u32, PCIE_SLCAP::Register>::new(port.read32(D28FX_SLCAP));
            slcap.modify(
                PCIE_SLCAP::PHYSICAL_SLOT_NUMBER.val(slot_number)
                    + PCIE_SLCAP::POWER_LIMIT_SCALE.val(u32::from(limit.scale) & 0x03)
                    + PCIE_SLCAP::POWER_LIMIT_VALUE.val(u32::from(limit.value)),
            );
            port.write32(D28FX_SLCAP, slcap.get());
            slot_number += 1;
        }
    }
}

/// Write-once lock `LCAP` ASPM capability on present ICH8/ICH9 PCIe root ports.
pub(crate) fn lock_pcie_aspm() {
    for func in 0u8..6 {
        let port = ecam::EcamDevice::new(0, PCIE_DEV, func);
        if port.read16(0) != 0xffff {
            port.write32(D28FX_LCAP, port.read32(D28FX_LCAP));
        }
    }
}

/// Initialize the ICH8/ICH9 DMI-to-PCI bridge (`D30:F0`).
pub(crate) fn init_pci_bridge() {
    let bridge = ecam::EcamDevice::new(0, PCI_BRIDGE_DEV, PCI_BRIDGE_FUNC);
    if bridge.read16(0) == 0xffff {
        return;
    }
    // SAFETY: ECAM is established by northbridge init; D30:F0 is a Type 1 bridge.
    let bridge_regs = unsafe { bridge.regs::<PciType1Config>() };
    bridge_regs.interrupt_line.set(0xff);
    bridge.and8_or8(D30F0_SMLT, 0x07, 0x04 << 3);
    bridge_regs.status_raw.set(bridge_regs.status_raw.get());
    bridge_regs
        .secondary_status_raw
        .set(bridge_regs.secondary_status_raw.get());
}

register_bitfields! [u32,
    /// SATA index 0x18, 32-bit. `GENx_TX1`/`GENx_TX2` are a port's "Gen x TX
    /// Initialization Field 1/2" in the ICH9 documentation. The ICH8 datasheet
    /// only gives register values, which fit the same layout.
    ///
    /// ICH8 wants bit 9 set, which it is out of reset.
    SIR18 [
        P0_GEN2_TX1 OFFSET(0) NUMBITS(3) [],
        P1_GEN2_TX1 OFFSET(3) NUMBITS(3) [],
        INIT OFFSET(6) NUMBITS(3) []
    ],
    /// SATA index 0x84, 32-bit.
    SIR84 [
        P2_GEN2_TX1 OFFSET(0) NUMBITS(3) [],
        P3_GEN2_TX1 OFFSET(3) NUMBITS(3) [],
        INIT OFFSET(6) NUMBITS(4) []
    ],
    /// SATA index 0x88, 32-bit.
    SIR88 [
        P0_GEN1_TX2 OFFSET(0) NUMBITS(3) [],
        P1_GEN1_TX2 OFFSET(3) NUMBITS(3) [],
        P2_GEN1_TX2 OFFSET(8) NUMBITS(3) [],
        P3_GEN1_TX2 OFFSET(11) NUMBITS(3) [],
        P0_GEN2_TX2 OFFSET(16) NUMBITS(3) [],
        P1_GEN2_TX2 OFFSET(19) NUMBITS(3) [],
        P2_GEN2_TX2 OFFSET(24) NUMBITS(3) [],
        P3_GEN2_TX2 OFFSET(27) NUMBITS(3) []
    ],
    /// SATA index 0x8c, 32-bit.
    SIR8C [
        INIT OFFSET(0) NUMBITS(8) [],
        INIT_HIGH OFFSET(8) NUMBITS(8) [],
        P0_GEN1_TX1 OFFSET(16) NUMBITS(3) [],
        P1_GEN1_TX1 OFFSET(19) NUMBITS(3) [],
        P2_GEN1_TX1 OFFSET(24) NUMBITS(3) [],
        P3_GEN1_TX1 OFFSET(27) NUMBITS(3) []
    ],
    /// SATA index 0xa0, 32-bit.
    SIRA0 [
        P4_GEN2_TX1 OFFSET(0) NUMBITS(3) [],
        P5_GEN2_TX1 OFFSET(3) NUMBITS(3) [],
        INIT OFFSET(6) NUMBITS(4) []
    ],
    /// SATA index 0xa8, 32-bit.
    SIRA8 [
        P4_GEN1_TX2 OFFSET(0) NUMBITS(3) [],
        P5_GEN1_TX2 OFFSET(3) NUMBITS(3) [],
        P4_GEN2_TX2 OFFSET(16) NUMBITS(3) [],
        P5_GEN2_TX2 OFFSET(19) NUMBITS(3) []
    ],
    /// SATA index 0xac, 32-bit.
    SIRAC [
        INIT OFFSET(0) NUMBITS(4) [],
        INIT_HIGH OFFSET(4) NUMBITS(12) [],
        P4_GEN1_TX1 OFFSET(16) NUMBITS(3) [],
        P5_GEN1_TX1 OFFSET(19) NUMBITS(3) []
    ]
];

/// SATA PCI 0xa0, 8-bit: selects the indexed register.
const SATA_SIDX: u16 = 0xa0;
/// SATA PCI 0xa4, 32-bit: data of the selected register.
const SATA_SDAT: u16 = 0xa4;

/// Indexed SATA register `index`, accessed from byte `byte` on.
///
/// Not [`super::ahci::sir`], which writes a 32-bit index.
fn sata_indexed<D: tock_registers::UIntLike, R: RegisterLongName>(
    sata: ecam::EcamDevice,
    index: u8,
    byte: u16,
) -> Indexed<MmioRegister<u8>, MmioRegister<D>, R> {
    // SAFETY: southbridge init owns the pair, and every access selects its
    // register first.
    unsafe {
        Indexed::new(
            sata.register(SATA_SIDX),
            sata.register(SATA_SDAT + byte),
            index,
        )
    }
}

/// SATA transmitter settings that differ between chipsets.
pub(crate) struct SataTx {
    /// `GEN1_TX1` of every port.
    pub gen1_tx1: u32,
    /// `GEN1_TX2` of every port.
    pub gen1_tx2: u32,
    /// Whether the settings of ports 2 and 3 exist.
    pub ports_2_3: bool,
}

/// Program the SATA transmitters.
pub(crate) fn sata_program_indexed(sata: ecam::EcamDevice, tx: SataTx) {
    sata_indexed::<u32, SIR18::Register>(sata, 0x18, 0)
        .modify(SIR18::INIT.val(0) + SIR18::P1_GEN2_TX1.val(3) + SIR18::P0_GEN2_TX1.val(3));
    // 0x28, 0x40, 0x78 and 0x94 take fixed values, with no per-port fields.
    sata_indexed::<u32, ()>(sata, 0x28, 0).set(0x00cc_2080);
    sata_indexed::<u8, ()>(sata, 0x40, 2).set(0x22);
    sata_indexed::<u8, ()>(sata, 0x78, 2).set(0x22);

    let mut sir88 = SIR88::P1_GEN2_TX2.val(4)
        + SIR88::P0_GEN2_TX2.val(4)
        + SIR88::P1_GEN1_TX2.val(tx.gen1_tx2)
        + SIR88::P0_GEN1_TX2.val(tx.gen1_tx2);
    let mut sir8c = SIR8C::P1_GEN1_TX1.val(tx.gen1_tx1)
        + SIR8C::P0_GEN1_TX1.val(tx.gen1_tx1)
        + SIR8C::INIT.val(0xaa)
        + SIR8C::INIT_HIGH.val(0);
    if tx.ports_2_3 {
        sata_indexed::<u32, SIR84::Register>(sata, 0x84, 0)
            .modify(SIR84::P3_GEN2_TX1.val(3) + SIR84::P2_GEN2_TX1.val(3));
        sir88 += SIR88::P3_GEN2_TX2.val(4)
            + SIR88::P2_GEN2_TX2.val(4)
            + SIR88::P3_GEN1_TX2.val(tx.gen1_tx2)
            + SIR88::P2_GEN1_TX2.val(tx.gen1_tx2);
        sir8c += SIR8C::P3_GEN1_TX1.val(tx.gen1_tx1) + SIR8C::P2_GEN1_TX1.val(tx.gen1_tx1);
    }
    sata_indexed::<u32, SIR88::Register>(sata, 0x88, 0).modify(sir88);
    sata_indexed::<u32, SIR8C::Register>(sata, 0x8c, 0).modify(sir8c);

    sata_indexed::<u32, ()>(sata, 0x94, 0).set(0x0000_0022);
    sata_indexed::<u32, SIRA0::Register>(sata, 0xa0, 0)
        .modify(SIRA0::P5_GEN2_TX1.val(3) + SIRA0::P4_GEN2_TX1.val(3));
    sata_indexed::<u32, SIRA8::Register>(sata, 0xa8, 0).modify(
        SIRA8::P5_GEN2_TX2.val(4)
            + SIRA8::P4_GEN2_TX2.val(4)
            + SIRA8::P5_GEN1_TX2.val(tx.gen1_tx2)
            + SIRA8::P4_GEN1_TX2.val(tx.gen1_tx2),
    );
    sata_indexed::<u32, SIRAC::Register>(sata, 0xac, 0).modify(
        SIRAC::P5_GEN1_TX1.val(tx.gen1_tx1)
            + SIRAC::P4_GEN1_TX1.val(tx.gen1_tx1)
            + SIRAC::INIT.val(0xa)
            + SIRAC::INIT_HIGH.val(0),
    );
}

/// ICH10 transmitter settings, before the ports are enabled.
/// [`sata_finish_indexed_ich10`] completes them.
pub(crate) fn sata_program_indexed_ich10(sata: ecam::EcamDevice) {
    // 0x40, 0x78 and 0x94 take fixed values, with no per-port fields.
    sata_indexed::<u8, ()>(sata, 0x40, 2).set(0x22);
    sata_indexed::<u8, ()>(sata, 0x78, 2).set(0x22);
    sata_indexed::<u8, ()>(sata, 0x94, 0).set(0x22);
    sata_indexed::<u32, SIR88::Register>(sata, 0x88, 0).modify(
        SIR88::P0_GEN1_TX2.val(4)
            + SIR88::P1_GEN1_TX2.val(4)
            + SIR88::P2_GEN1_TX2.val(4)
            + SIR88::P3_GEN1_TX2.val(4)
            + SIR88::P0_GEN2_TX2.val(4)
            + SIR88::P1_GEN2_TX2.val(4)
            + SIR88::P2_GEN2_TX2.val(4)
            + SIR88::P3_GEN2_TX2.val(4),
    );
    sata_indexed::<u32, SIR8C::Register>(sata, 0x8c, 0).modify(
        SIR8C::INIT.val(0xaa)
            + SIR8C::P0_GEN1_TX1.val(1)
            + SIR8C::P1_GEN1_TX1.val(1)
            + SIR8C::P2_GEN1_TX1.val(1)
            + SIR8C::P3_GEN1_TX1.val(1),
    );
    sata_indexed::<u32, SIRA8::Register>(sata, 0xa8, 0).modify(
        SIRA8::P4_GEN1_TX2.val(4)
            + SIRA8::P5_GEN1_TX2.val(4)
            + SIRA8::P4_GEN2_TX2.val(4)
            + SIRA8::P5_GEN2_TX2.val(4),
    );
    sata_indexed::<u32, SIRAC::Register>(sata, 0xac, 0)
        .modify(SIRAC::INIT.val(0xa) + SIRAC::P4_GEN1_TX1.val(1) + SIRAC::P5_GEN1_TX1.val(1));
    sata_indexed::<u32, SIR18::Register>(sata, 0x18, 0)
        .modify(SIR18::INIT.val(0) + SIR18::P0_GEN2_TX1.val(3) + SIR18::P1_GEN2_TX1.val(3));
    let sir28 = sata_indexed::<u32, ()>(sata, 0x28, 0);
    sir28.set(sir28.get() | 0x000c_0000);
    sata_indexed::<u32, SIR84::Register>(sata, 0x84, 0)
        .modify(SIR84::INIT.val(0) + SIR84::P2_GEN2_TX1.val(3) + SIR84::P3_GEN2_TX1.val(3));
    sata_indexed::<u32, SIRA0::Register>(sata, 0xa0, 0)
        .modify(SIRA0::INIT.val(0) + SIRA0::P4_GEN2_TX1.val(3) + SIRA0::P5_GEN2_TX1.val(3));
}

/// Lower the Gen 1 settings of ICH10 ports 0-3, once the ports are enabled.
pub(crate) fn sata_finish_indexed_ich10(sata: ecam::EcamDevice) {
    // Each byte holds the 3-bit setting of two ports: 2 for both.
    for (index, byte) in [(0x8c, 2), (0x88, 0), (0x8c, 3), (0x88, 1)] {
        sata_indexed::<u8, ()>(sata, index, byte).set(0x12);
    }
}

/// Clear I/O, memory, and bus-master enables on a bus-0 PCI device before
/// hiding it via Function Disable.
pub(crate) fn clear_pci_command(dev: u8, func: u8) {
    let pci = ecam::EcamDevice::new(0, dev, func);
    if pci.read16(0) != 0xffff {
        // SAFETY: ECAM is established by northbridge init.
        unsafe { pci.regs::<PciType0Config>() }.command.modify(
            PCI_COMMAND_BITS::IO_SPACE::CLEAR
                + PCI_COMMAND_BITS::MEMORY_SPACE::CLEAR
                + PCI_COMMAND_BITS::BUS_MASTER::CLEAR,
        );
    }
}

/// Initialize legacy ISA DMA controllers on x86 targets.
pub(crate) fn init_isa_dma() {
    #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
    fstart_arch::x86::legacy_pc::initialize_isa_dma();
}

/// Initialize the dual i8259 PICs with IRQ 9 level-triggered for ACPI SCI.
pub(crate) fn init_i8259_sci_irq9() {
    #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
    // SAFETY: standard x86 legacy PIC and ELCR I/O ports.
    unsafe {
        fstart_arch::x86::legacy_pc::setup_i8259();
        let elcr2 = fstart_core::pio::inb(0x4d1);
        fstart_core::pio::outb(0x4d1, elcr2 | (1 << 1));
    }
}

/// Detect and acknowledge an ACPI S3 wake from `PM1_STS`/`PM1_CNT`.
///
/// Clears `SLP_TYP` when S3 wake is detected so a subsequent warm reset
/// cold-boots instead of re-detecting resume.
pub(crate) fn detect_s3_resume(pm: &pmio::PmIo) -> bool {
    const SLP_TYP_S3: u32 = 5 << 10;

    // Sleep type survives loss of DRAM power: require an actual wake.
    if pm.read16(pmio::PM1_STS) & pmio::WAK_STS == 0 {
        return false;
    }
    let pm1_cnt = pm.read32(pmio::PM1_CNT);
    let slp_typ = pm1_cnt & pmio::SLP_TYP_MASK;
    if slp_typ == SLP_TYP_S3 {
        pm.write32(pmio::PM1_CNT, pm1_cnt & !pmio::SLP_TYP_MASK);
        true
    } else {
        false
    }
}

/// Enable the ICH8/ICH9 I801 SMBus controller after clearing its hidden
/// clock-gating bits at config offset `0x80`.
pub(crate) fn enable_i801_smbus(dev: u8, func: u8, devfn: u8, smbus_base: u16) -> I801SmBus {
    let smbus_pci = ecam::EcamDevice::new(0, dev, func);
    smbus_pci.and16(0x80, !((1 << 8) | (1 << 10) | (1 << 12) | (1 << 14)));
    I801SmBus::enable_on_i801(devfn, smbus_base)
}

/// Port arbitration table of DMI virtual channel 1 on ICH8 and ICH9: RCBA
/// `PAT`, 0x30-0x6f, 128 phases of 4 bits.
pub(crate) const VC1_PAT: [u8; 64] = [
    0x0f, 0x00, 0x00, 0x00, 0x00, 0x00, 0x0f, 0x00, 0x00, 0x00, 0x00, 0x00, 0xf0, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x0f, 0x00, 0x00, 0x00, 0x00, 0x00, 0xf0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x0f, 0x00, 0x00, 0x00, 0x00, 0x00, 0x0f, 0x00, 0x00, 0x00, 0x00, 0x00, 0xf0, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x0f, 0x00, 0x00, 0x00, 0x00, 0x00, 0xf0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
];

/// Accept the virtual channels an Intel 4 Series northbridge offers on DMI,
/// between its two halves of the link setup. ICH7 and ICH10 have these
/// registers at the same place in the root complex.
///
/// # Safety
/// `rcba` must be the enabled root complex window of the southbridge.
pub(crate) unsafe fn accept_dmi_channels(rcba: usize) -> Result<(), ServiceError> {
    const V0CTL: u32 = 0x14;
    const V1CAP: u32 = 0x1c;
    const V1CTL: u32 = 0x20;
    const V1STS: u32 = 0x26;
    const LCTL: u32 = 0x1a8;
    const DMC: u32 = 0x2010;
    // SAFETY: forwarded from the caller. The window is 16 KiB.
    let rcba = unsafe { MmioWindow::new(rcba, 0x4000) };
    // Channel 1 has ID 1 and takes traffic class 7.
    rcba.clrsetbits32(V1CTL, 7 << 24, 1 << 24);
    rcba.clrsetbits8(V1CTL, 0xfe, 1 << 7);
    rcba.clrbits8(V0CTL, 0xfe);
    rcba.clrsetbits32(V1CTL, 7 << 17, 4 << 17);
    for (offset, phases) in (0x30..).step_by(4).zip(VC1_PAT.as_chunks().0) {
        rcba.write32(offset, u32::from_le_bytes(*phases));
    }
    rcba.setbits32(V1CTL, 1 << 16);
    rcba.setbits32(V1CTL, 1 << 31);
    if !fstart_arch::wait_us(10_000, || rcba.read8(V1STS) & 0b11 == 0) {
        fstart_log::error!("ich: DMI virtual channel 1 does not come up");
        return Err(ServiceError::Timeout);
    }
    // Power management of the link stays off.
    rcba.clrbits16(LCTL, 0b11);
    rcba.clrsetbits32(DMC, 3 << 10, 1 << 10);
    rcba.clrsetbits32(V1CAP, 0x7f << 16, 0x12 << 16);
    Ok(())
}

/// Enable I/O space and bus mastering on each present, enabled UHCI controller.
pub(crate) fn enable_uhci_controllers(controllers: &[(u8, u8)], enabled: &[bool]) {
    for (idx, &(dev, func)) in controllers.iter().enumerate() {
        if !enabled[idx] {
            continue;
        }
        let uhci = ecam::EcamDevice::new(0, dev, func);
        if uhci.read16(0) != 0xffff {
            // SAFETY: ECAM is established by northbridge init.
            unsafe { uhci.regs::<PciType0Config>() }
                .command
                .modify(PCI_COMMAND_BITS::IO_SPACE::SET + PCI_COMMAND_BITS::BUS_MASTER::SET);
        }
    }
}

/// Initialize the ICH8/ICH9 High Definition Audio controller and program codec
/// verb tables.
pub(crate) fn init_hda_ich8_ich9(label: &str, hda_dev: u8, hda_func: u8, config: &HdaConfig) {
    let hda = ecam::EcamDevice::new(0, hda_dev, hda_func);
    if hda.read16(0) == 0xffff {
        fstart_log::info!("{}: HDA device not present", label);
        return;
    }

    // ESD, link and virtual channel setup before codec reset.
    super::hda::setup_ich_link(hda);
    hda.and8(0x4d, !(1 << 7));
    hda.write32(0x74, hda.read32(0x74));

    // MMIO base as enumeration assigned it. The HD Audio BAR is 64-bit
    // capable, so the low dword alone is not necessarily the address.
    let Some(bar0) = hda.memory_bar(0x10) else {
        fstart_log::error!("{}: HDA BAR0 is unassigned", label);
        return;
    };
    // SAFETY: ECAM is established by northbridge init.
    unsafe { hda.regs::<PciType0Config>() }
        .command
        .modify(PCI_COMMAND_BITS::MEMORY_SPACE::SET + PCI_COMMAND_BITS::BUS_MASTER::SET);

    // SAFETY: BAR0 as PCI enumeration assigned it, memory decode enabled
    // above.
    let window = unsafe { super::hda::bar0_window(bar0) };
    let Some(controller) = window.and_then(HdaController::new) else {
        fstart_log::error!("{}: HDA BAR0 is not addressable", label);
        return;
    };
    let codec_mask = controller
        .detect_codecs(CodecMask::ALL, &mut Udelay)
        .unwrap_or_default();
    if !codec_mask.is_empty() {
        let programmed = controller.program_verb_tables(config, codec_mask, &mut Udelay);
        fstart_log::info!(
            "{}: HDA codec_mask={:#x}, programmed={} tables",
            label,
            codec_mask.bits() as u32,
            programmed as u32,
        );
    }
}

/// Write `PIRQA..D` and `PIRQE..H` routing bytes to the LPC bridge registers.
pub(crate) fn write_pirq_routes(
    pirqa_rout: &MmioReadWrite<u32>,
    pirqe_rout: &MmioReadWrite<u32>,
    routing: &[u8; 8],
) {
    pirqa_rout.set(u32::from_le_bytes([
        routing[0], routing[1], routing[2], routing[3],
    ]));
    pirqe_rout.set(u32::from_le_bytes([
        routing[4], routing[5], routing[6], routing[7],
    ]));
}

/// Pair of low/high RCBA I/O trap registers (`IOTRn`).
pub(crate) type IoTrapRegPair<'a, Lo, Hi> =
    (&'a MmioReadWrite<u32, Lo>, &'a MmioReadWrite<u32, Hi>);

/// Program ICH8/ICH9 RCBA I/O trap registers `IOTR0..3`.
pub(crate) fn program_io_traps<Lo: RegisterLongName, Hi: RegisterLongName>(
    iotr_regs: [IoTrapRegPair<'_, Lo, Hi>; 4],
    traps: &[IoTrapConfig],
) {
    for trap in traps.iter().copied() {
        let Some((low, high)) = trap.encode() else {
            continue;
        };
        if let Some((lo_reg, hi_reg)) = iotr_regs.get(usize::from(trap.index)) {
            lo_reg.set(low);
            hi_reg.set(high);
        }
    }
}
