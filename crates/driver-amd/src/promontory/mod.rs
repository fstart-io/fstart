// SPDX-License-Identifier: MIT OR Apache-2.0
//! Direct-attached 400-series Promontory. Run after the SoC has trained the
//! southbridge link and before PCI enumeration. The caller owns PCI routing,
//! MMIO reservations and the SoC-specific DXIO link-speed operation.

mod program;
#[cfg(test)]
mod tests;
mod window;

use fstart_core::{
    mmio::{BarReg, MmioWindow},
    services::timer::Timer,
};
use fstart_pci::{
    EcamDevice, PCI_BAR0, PCI_BRIDGE_BUSES, PCI_CMD_BUS_MASTER, PCI_CMD_MEMORY, PCI_COMMAND,
    PCI_EXP_LNKCTL, PCI_EXP_LNKSTA, PCI_EXPRESS_LINK_CONTROL, PCI_EXPRESS_LINK_STATUS,
    PCI_HEADER_TYPE_BRIDGE, PCI_MEMORY_BAR, PCI_MEMORY_BASE, PCI_PRIMARY_BUS, PciAddress,
    PciRootInfo,
};
use tock_registers::{
    LocalRegisterCopy,
    interfaces::{Readable, Writeable},
};
use zerocopy::{FromBytes, Immutable, KnownLayout, little_endian::U32};

pub use program::{DevSlp, Policy, Preload, SataMode, SataPolicy, UsbPolicy};
use window::{Indirect, SataWindow};

const WINDOW_SIZE: u32 = 1 << 20;
const RUNNING: u32 = 0x55aa_55aa;
const FIRMWARE_STATUS: u16 = 0xf0;
const ENABLE_MEMORY: u16 = PCI_CMD_MEMORY | PCI_CMD_BUS_MASTER;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    Resources,
    ChipsetNotFound,
    MissingFunction,
    InvalidImage,
    Link,
    IndexBusy,
    DownloadBusy,
    DownloadAddress,
    Activation,
    BoardId(u8),
}

const FIRMWARE_PAYLOAD_SIZE: usize = 0x1c000;

#[derive(FromBytes, Immutable, KnownLayout)]
#[repr(C)]
struct FirmwareHeader {
    signature: [u8; 4],
    length: U32,
    checksum: U32,
}

/// The validated flash `_PT_` section; the header length includes its 12 bytes.
#[derive(Clone, Copy)]
pub struct Firmware<'a>(&'a [u8; FIRMWARE_PAYLOAD_SIZE]);

impl<'a> Firmware<'a> {
    /// Validate once before the image can be handed to the hardware loader.
    pub fn parse(image: &'a [u8]) -> Result<Self, Error> {
        let (header, bytes) =
            FirmwareHeader::ref_from_prefix(image).map_err(|_| Error::InvalidImage)?;
        if header.signature != *b"_PT_" || header.length.get() != 0x1c00c {
            return Err(Error::InvalidImage);
        }
        let payload = bytes.first_chunk().ok_or(Error::InvalidImage)?;
        let sum: u32 = payload.iter().copied().map(u32::from).sum();
        if sum != header.checksum.get() {
            return Err(Error::InvalidImage);
        }
        Ok(Self(payload))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinkSpeed {
    Gen1,
    Restore,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BootState {
    AlreadyRunning,
    Uploaded,
}

/// This root's mapped ECAM, reserved temporary secondary bus, and a 1 MiB
/// non-prefetchable aperture below 4 GiB. No PLX bus walk is performed.
#[derive(Clone, Copy)]
pub struct Resources {
    pub ecam: PciRootInfo,
    pub mapped_ecam_bytes: usize,
    pub root_port: PciAddress,
    pub secondary: u8,
    pub mmio: MmioWindow,
}

impl Resources {
    fn device(&self, address: PciAddress) -> Result<EcamDevice, Error> {
        EcamDevice::from_root(self.ecam, self.mapped_ecam_bytes, address).ok_or(Error::Resources)
    }

    fn access(&self) -> Result<Bridge, Error> {
        if self.secondary <= self.root_port.bus() {
            return Err(Error::Resources);
        }
        bar_base(self.mmio)?;
        let root = self.device(self.root_port)?;
        if root.header_type() != PCI_HEADER_TYPE_BRIDGE {
            return Err(Error::ChipsetNotFound);
        }
        let [xhci, sata, gpio] = [0, 1, 2].map(|function| {
            self.device(PciAddress::new(
                self.root_port.segment(),
                self.secondary,
                0,
                function,
            ))
        });
        Bridge::connect(root, xhci?, sata?, gpio?, self.secondary)
    }

    /// xHCI PEI, GPIO PEI and CBS PEI, in cold-boot order. Skips upload and
    /// CBS when the firmware marker is already set. GPIO straps still apply.
    /// `link` must restore the board's trained speed even after a failed Gen1
    /// request; the callback is only used when the link is not already Gen1.
    pub fn initialize(
        &self,
        timer: &dyn Timer,
        firmware: Firmware<'_>,
        policy: &Policy,
        gpio: Option<&BoardId<'_>>,
        mut link: impl FnMut(LinkSpeed) -> Result<(), Error>,
    ) -> Result<BootState, Error> {
        let bridge = self.access()?;
        let state = if bridge.xhci.read32(FIRMWARE_STATUS) == RUNNING {
            BootState::AlreadyRunning
        } else {
            bridge.load_firmware(self.mmio, timer, firmware, &policy.preload, &mut link)?;
            BootState::Uploaded
        };
        if let Some(gpio) = gpio {
            bridge.check_board_id(gpio)?;
        }
        if state == BootState::Uploaded {
            if bridge.sata.vendor_id() != 0x1022 {
                return Err(Error::MissingFunction);
            }
            {
                let aperture = TemporaryXhci::map(&bridge, self.mmio)?;
                program::configure_usb(&aperture.indirect(timer), &policy.usb)?;
            }
            let cmd = bridge.sata.read16(PCI_COMMAND);
            bridge.sata.write16(PCI_COMMAND, cmd | ENABLE_MEMORY);
            program::configure_sata(&SataWindow(&bridge.sata), &policy.sata);
            bridge.sata.write16(PCI_COMMAND, cmd);
        }
        Ok(state)
    }
}

fn bar_base(mmio: MmioWindow) -> Result<u32, Error> {
    let base = u32::try_from(mmio.base()).map_err(|_| Error::Resources)?;
    if mmio.size() != WINDOW_SIZE || !base.is_multiple_of(WINDOW_SIZE) {
        return Err(Error::Resources);
    }
    Ok(base)
}

struct Bridge {
    root: EcamDevice,
    xhci: EcamDevice,
    sata: EcamDevice,
    gpio: EcamDevice,
    buses: u32,
}

impl Bridge {
    fn connect(
        root: EcamDevice,
        xhci: EcamDevice,
        sata: EcamDevice,
        gpio: EcamDevice,
        secondary: u8,
    ) -> Result<Self, Error> {
        let buses = root.read32(PCI_PRIMARY_BUS);
        let fields = PCI_BRIDGE_BUSES::PRIMARY.val(root.bus().into())
            + PCI_BRIDGE_BUSES::SECONDARY.val(secondary.into())
            + PCI_BRIDGE_BUSES::SUBORDINATE.val(secondary.into());
        let routed = fields.modify(buses);
        root.write32(PCI_PRIMARY_BUS, routed);
        let bridge = Self {
            root,
            xhci,
            sata,
            gpio,
            buses,
        };
        if root.read32(PCI_PRIMARY_BUS) != routed {
            return Err(Error::Resources);
        }
        if xhci.vendor_id() != 0x1022
            || !matches!(xhci.device_id(), 0x43d0..=0x43d3 | 0x43d5 | 0x43d6 | 0x43d8)
        {
            return Err(Error::ChipsetNotFound);
        }
        Ok(bridge)
    }

    fn load_firmware(
        &self,
        mmio: MmioWindow,
        timer: &dyn Timer,
        firmware: Firmware<'_>,
        policy: &Preload,
        link: &mut impl FnMut(LinkSpeed) -> Result<(), Error>,
    ) -> Result<(), Error> {
        let root_cap = self.root.pcie_capability().ok_or(Error::Link)?.0;
        let status = LocalRegisterCopy::<u16, PCI_EXPRESS_LINK_STATUS::Register>::new(
            self.root.read16(root_cap + PCI_EXP_LNKSTA),
        );
        let change_speed = status.read(PCI_EXPRESS_LINK_STATUS::SPEED) != 1;
        if change_speed && let Err(error) = link(LinkSpeed::Gen1) {
            let _restore = link(LinkSpeed::Restore);
            return Err(error);
        }
        let aspm = [self.root, self.xhci, self.sata, self.gpio].map(Aspm::disable);
        let aperture = TemporaryXhci::map(self, mmio);
        let result = aperture
            .as_ref()
            .map_err(|error| *error)
            .and_then(|window| {
                let pt = window.indirect(timer);
                let signature = fstart_arch::x86::cpuid(0x8000_0001).0;
                program::preload(&pt, self.xhci.device_id(), signature, policy)?;
                program::upload(&pt, firmware)
            });
        // Retrain before restoring ASPM and undoing the temporary aperture.
        let restore = if change_speed {
            link(LinkSpeed::Restore)
        } else {
            Ok(())
        };
        drop(aspm);
        drop(aperture);
        result.and(restore)
    }

    fn check_board_id(&self, gpio: &BoardId<'_>) -> Result<(), Error> {
        let root_cmd = self.root.read16(PCI_COMMAND);
        self.root.write16(
            PCI_COMMAND,
            root_cmd | ENABLE_MEMORY | fstart_pci::PCI_CMD_IO,
        );
        (gpio.enable_route)();
        let result = with_gpio(&self.gpio, gpio.window, |mmio| {
            for (reg, value) in [
                (GPIO_DIRECTION, gpio.direction),
                (GPIO_INPUT, gpio.input_latch),
                (GPIO_OUTPUT, gpio.output_latch),
            ] {
                mmio.reg(reg).set(value);
            }
            let id = mmio.reg(GPIO_STRAPS).get() & gpio.mask;
            if id == gpio.expected {
                Ok(())
            } else {
                Err(Error::BoardId(id))
            }
        });
        self.root.write16(PCI_COMMAND, root_cmd);
        result
    }
}

impl Drop for Bridge {
    fn drop(&mut self) {
        self.root.write32(PCI_PRIMARY_BUS, self.buses);
    }
}

/// xHCI BAR0 width comes from its attributes, not from BAR1's value.
struct Bar0 {
    low: u32,
    high: Option<u32>,
}

impl Bar0 {
    fn read(xhci: &EcamDevice) -> Result<Self, Error> {
        let low = xhci.read32(PCI_BAR0);
        let fields = LocalRegisterCopy::<u32, PCI_MEMORY_BAR::Register>::new(low);
        if fields.is_set(PCI_MEMORY_BAR::IO_SPACE) {
            return Err(Error::Resources);
        }
        let high = match fields.read(PCI_MEMORY_BAR::TYPE) {
            0 => None,
            2 => Some(xhci.read32(PCI_BAR0 + 4)),
            _ => return Err(Error::Resources),
        };
        Ok(Self { low, high })
    }

    fn points_to(&self, base: u32) -> bool {
        self.low & !0xf == base && self.high.unwrap_or_default() == 0
    }
}

struct TemporaryXhci<'a> {
    bridge: &'a Bridge,
    mmio: MmioWindow,
    root_command: u16,
    root_memory: u32,
    xhci_command: u16,
    bar: Bar0,
}

impl<'a> TemporaryXhci<'a> {
    fn map(bridge: &'a Bridge, mmio: MmioWindow) -> Result<Self, Error> {
        let base = bar_base(mmio)?;
        let (root, xhci) = (&bridge.root, &bridge.xhci);
        let saved = Self {
            bridge,
            mmio,
            root_command: root.read16(PCI_COMMAND),
            root_memory: root.read32(PCI_MEMORY_BASE),
            xhci_command: xhci.read16(PCI_COMMAND),
            bar: Bar0::read(xhci)?,
        };
        xhci.write16(PCI_COMMAND, saved.xhci_command & !ENABLE_MEMORY);
        root.write16(PCI_COMMAND, saved.root_command & !ENABLE_MEMORY);
        if saved.bar.high.is_some() {
            xhci.write32(PCI_BAR0 + 4, 0);
        }
        xhci.write32(PCI_BAR0, base);
        let megabyte = base >> 16;
        let window = megabyte | megabyte << 16;
        root.write32(PCI_MEMORY_BASE, window);
        root.write16(PCI_COMMAND, saved.root_command | ENABLE_MEMORY);
        xhci.write16(PCI_COMMAND, saved.xhci_command | ENABLE_MEMORY);
        if !Bar0::read(xhci)?.points_to(base) || root.read32(PCI_MEMORY_BASE) != window {
            return Err(Error::Resources);
        }
        Ok(saved)
    }

    fn indirect<'b>(&'b self, timer: &'b dyn Timer) -> Indirect<'b> {
        Indirect::new(self.mmio, &self.bridge.xhci, timer)
    }
}

impl Drop for TemporaryXhci<'_> {
    fn drop(&mut self) {
        let (root, xhci) = (&self.bridge.root, &self.bridge.xhci);
        xhci.write16(PCI_COMMAND, self.xhci_command & !ENABLE_MEMORY);
        root.write16(PCI_COMMAND, self.root_command & !ENABLE_MEMORY);
        xhci.write32(PCI_BAR0, self.bar.low);
        if let Some(high) = self.bar.high {
            xhci.write32(PCI_BAR0 + 4, high);
        }
        root.write32(PCI_MEMORY_BASE, self.root_memory);
        xhci.write16(PCI_COMMAND, self.xhci_command);
        root.write16(PCI_COMMAND, self.root_command);
    }
}

struct Aspm(EcamDevice, u16, u16);
impl Aspm {
    fn disable(pci: EcamDevice) -> Option<Self> {
        let register = pci.pcie_capability()?.0 + PCI_EXP_LNKCTL;
        let original = pci.read16(register);
        pci.write16(
            register,
            PCI_EXPRESS_LINK_CONTROL::ASPM_CONTROL::Disabled.modify(original),
        );
        Some(Self(pci, register, original))
    }
}
impl Drop for Aspm {
    fn drop(&mut self) {
        self.0.write16(self.1, self.2);
    }
}

/// GPIO PEI policy: the function-2 aperture reserved by the platform and
/// the board strap mask/expected masked value (within input byte zero).
#[derive(Clone, Copy)]
pub struct BoardId<'a> {
    /// Configure root-port forwarding before decoding the GPIO function.
    pub enable_route: &'a dyn Fn(),
    pub window: MmioWindow,
    pub direction: u32,
    pub input_latch: u32,
    pub output_latch: u32,
    pub mask: u8,
    pub expected: u8,
}

const GPIO_DIRECTION: BarReg<u32> = BarReg::new(0);
const GPIO_INPUT: BarReg<u32> = BarReg::new(4);
const GPIO_OUTPUT: BarReg<u32> = BarReg::new(8);
const GPIO_STRAPS: BarReg<u8> = BarReg::new(4);
const GPIO_OUTPUT_LOW: BarReg<u8> = BarReg::new(8);
const GPIO_BASE: u16 = 0x40;
const GPIO_ENABLE: u16 = 0x48;

fn with_gpio(
    gpio: &EcamDevice,
    window: MmioWindow,
    run: impl FnOnce(MmioWindow) -> Result<(), Error>,
) -> Result<(), Error> {
    let base = u32::try_from(window.base()).map_err(|_| Error::Resources)?;
    if window.size() < 0x1000 || !base.is_multiple_of(0x1000) {
        return Err(Error::Resources);
    }
    if gpio.read32(0) != 0x43c6_1022 {
        return Err(Error::MissingFunction);
    }
    let cmd = gpio.read16(PCI_COMMAND);
    let bar = gpio.read32(GPIO_BASE);
    let high = gpio.read32(GPIO_BASE + 4);
    let control = gpio.read32(GPIO_ENABLE);
    gpio.write16(PCI_COMMAND, cmd & !ENABLE_MEMORY);
    gpio.write32(GPIO_BASE, base);
    gpio.write32(GPIO_BASE + 4, 0);
    gpio.write32(GPIO_ENABLE, control | 1);
    gpio.write16(PCI_COMMAND, cmd | ENABLE_MEMORY);
    let result = if gpio.read32(GPIO_BASE) == base
        && gpio.read32(GPIO_BASE + 4) == 0
        && gpio.read32(GPIO_ENABLE) & 1 != 0
    {
        run(window)
    } else {
        Err(Error::Resources)
    };
    gpio.write16(PCI_COMMAND, cmd & !ENABLE_MEMORY);
    gpio.write32(GPIO_ENABLE, control);
    gpio.write32(GPIO_BASE, bar);
    gpio.write32(GPIO_BASE + 4, high);
    gpio.write16(PCI_COMMAND, cmd);
    result
}

/// Chipset GPIO DXE output programming, after enum on the assigned function 2.
/// `pins` are firmware-owned outputs; this updates only those output latches.
pub fn set_gpio_outputs(
    gpio: &EcamDevice,
    window: MmioWindow,
    pins: u8,
    high: u8,
) -> Result<(), Error> {
    with_gpio(gpio, window, |mmio| {
        let reg = mmio.reg(GPIO_OUTPUT_LOW);
        reg.set((reg.get() & !pins) | (high & pins));
        Ok(())
    })
}

/// ReadyToBoot, after enumeration. Address `mmio` at the assigned xHCI BAR0.
pub fn finish_boot(
    xhci: &EcamDevice,
    mmio: MmioWindow,
    timer: &dyn Timer,
    state: BootState,
) -> Result<(), Error> {
    if state == BootState::AlreadyRunning {
        return Ok(());
    }
    // The allocator's BAR: the size of the function's, not of the upload's
    // aperture.
    let base = u32::try_from(mmio.base()).map_err(|_| Error::Resources)?;
    if mmio.size() < 0x4000 || !Bar0::read(xhci)?.points_to(base) {
        return Err(Error::Resources);
    }
    let cmd = xhci.read16(PCI_COMMAND);
    xhci.write16(PCI_COMMAND, cmd | ENABLE_MEMORY);
    let result = program::finish(&Indirect::new(mmio, xhci, timer));
    xhci.write16(PCI_COMMAND, cmd);
    result
}
