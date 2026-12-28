//! Global ECAM PCI config space access.
//!
//! Call [`init`] once after programming PCIEXBAR, then create [`EcamDevice`]
//! handles to access individual devices.

use core::marker::PhantomData;
use core::sync::atomic::{AtomicUsize, Ordering};

use crate::{
    ConfigRegionAccess, PCI_CAP_ID_PCIE, PCI_CAP_ID_SSVID, PCI_EXP_FLAGS, PCI_EXPRESS_CAPABILITIES,
    PciAddress,
};

/// A PCI Express Capabilities word, as [`EcamDevice::pcie_capability`] reads it.
pub type PcieFlags = tock_registers::LocalRegisterCopy<u16, PCI_EXPRESS_CAPABILITIES::Register>;

static BASE: AtomicUsize = AtomicUsize::new(0);
/// PCI segments the window at [`BASE`] decodes, 256 MiB each ([`init_segments`]).
static SEGMENTS: AtomicUsize = AtomicUsize::new(1);

#[cfg(test)]
#[path = "ecam_caps_tests.rs"]
mod capability_tests;

pub(crate) const FUNCTION_CONFIG_BYTES: usize = 0x1000;

/// ECAM function offset from the segment's bus-zero mapping.
#[inline]
pub fn function_offset(address: PciAddress) -> usize {
    ((address.bus() as usize) << 20)
        | ((address.device() as usize) << 15)
        | ((address.function() as usize) << 12)
}

/// Set the ECAM base address. Call exactly once after the CF8/CFC
/// write that programs PCIEXBAR.
pub fn init(base: usize) {
    init_segments(base, 1);
}

/// Bytes of one segment's ECAM (256 buses).
pub const SEGMENT_SIZE: usize = 256 << 20;

/// Set the base of an ECAM window of `segments` PCI segments, segment `s`
/// at `base + s * 256 MiB` (AMD's `MMIO_CFG_BASE` with a bus range above
/// 256). [`GlobalEcam`] and [`EcamDevice`] handles then reach every
/// segment below `segments`.
pub fn init_segments(base: usize, segments: u16) {
    // Mask off low 20 bits — callers may pass the raw PCIEXBAR value
    // which includes enable/size bits. ECAM addresses are 1 MiB-aligned.
    SEGMENTS.store(usize::from(segments.max(1)), Ordering::Release);
    BASE.store(base & !0xF_FFFF, Ordering::Release);
}

/// Segments of the global window ([`init_segments`]).
#[inline]
pub fn segments() -> u16 {
    SEGMENTS.load(Ordering::Acquire) as u16
}

/// Where the function `address` is mapped in a window of `segments` at
/// `base` (0: unmapped).
#[inline]
fn global_address(base: usize, segments: usize, address: PciAddress) -> Option<usize> {
    let segment = usize::from(address.segment());
    if base == 0 || segment >= segments {
        return None;
    }
    base.checked_add(segment.checked_mul(SEGMENT_SIZE)?)?
        .checked_add(function_offset(address))
}

/// Return the current ECAM base (0 if uninitialised).
#[inline]
pub fn base() -> usize {
    BASE.load(Ordering::Acquire)
}

/// How the byte and word registers of an ECAM window are read: as
/// [`ExactReads`] or [`DwordReads`]. Writes always use their exact width:
/// widening one would write back a neighbour's write-1-to-clear bits.
pub trait EcamReads: sealed::NarrowReads + Copy + Eq + core::fmt::Debug {}

mod sealed {
    use super::{EcamDevice, EcamReads};

    /// Seals [`EcamReads`]; drivers use [`EcamDevice::try_read8`] and
    /// [`EcamDevice::try_read16`].
    pub trait NarrowReads: Sized {
        fn read8(device: &EcamDevice<Self>, reg: u16) -> Option<u8>
        where
            Self: EcamReads;
        fn read16(device: &EcamDevice<Self>, reg: u16) -> Option<u16>
        where
            Self: EcamReads;
    }
}

/// Each read has the width of its register.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ExactReads;

/// The window only supports aligned dword reads; narrower registers are
/// extracted from a dword.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DwordReads;

impl EcamReads for ExactReads {}
impl EcamReads for DwordReads {}

impl sealed::NarrowReads for ExactReads {
    fn read8(device: &EcamDevice<Self>, reg: u16) -> Option<u8> {
        let addr = device.register_address(reg, 1)?;
        // SAFETY: the owning region validated this mapped function.
        Some(unsafe { access::read8(addr) })
    }

    fn read16(device: &EcamDevice<Self>, reg: u16) -> Option<u16> {
        let addr = device.register_address(reg, 2)?;
        // SAFETY: mapped and aligned register within this function.
        Some(unsafe { access::read16(addr) })
    }
}

impl sealed::NarrowReads for DwordReads {
    fn read8(device: &EcamDevice<Self>, reg: u16) -> Option<u8> {
        let bytes = device.try_read32(reg & !3)?.to_le_bytes();
        Some(bytes[usize::from(reg & 3)])
    }

    fn read16(device: &EcamDevice<Self>, reg: u16) -> Option<u16> {
        if !reg.is_multiple_of(2) {
            return None;
        }
        let bytes = device.try_read32(reg & !3)?.to_le_bytes();
        let off = usize::from(reg & 2);
        Some(u16::from_le_bytes([bytes[off], bytes[off + 1]]))
    }
}

/// A PCI device handle bound to a mapped function or the global ECAM region.
///
/// Regular word/dword accessors require alignment. The explicit unaligned
/// x86 accessors require an unsafe block and a device-specific justification
/// for the complete load/store span:
///
/// ```compile_fail,E0133
/// let device = fstart_pci::EcamDevice::new(0, 0, 0);
/// device.try_read16_unaligned(0x41);
/// device.try_write16_unaligned(0x41, 0);
/// device.try_read32_unaligned(0x42);
/// device.try_write32_unaligned(0x42, 0);
/// ```
///
/// Those and the raw register views (`regs`, `register`, `try_register`)
/// load their exact width, so a window with [`DwordReads`] has none:
///
/// ```compile_fail,E0599
/// fn status(device: fstart_pci::EcamDevice<fstart_pci::DwordReads>) -> &'static u16 {
///     unsafe { device.regs() }
/// }
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EcamDevice<R: EcamReads = ExactReads> {
    address: PciAddress,
    config_base: Option<usize>,
    reads: PhantomData<R>,
}

// Handles of the global window (`init`), which has exact reads, and what
// always loads its own width.
impl EcamDevice {
    /// Create a new ECAM device handle for a PCI function address.
    #[inline]
    pub fn new_address(address: PciAddress) -> Self {
        Self {
            address,
            config_base: None,
            reads: PhantomData,
        }
    }

    /// Create a new segment-zero ECAM device handle.
    #[inline]
    pub fn new(bus: u8, device: u8, function: u8) -> Self {
        Self::new_address(PciAddress::new(0, bus, device, function))
    }

    /// Create a segment-zero handle for the 8-bit `devfn` a chipset table
    /// holds ([`crate::devfn`]).
    #[inline]
    pub fn from_devfn(bus: u8, devfn: u8) -> Self {
        let (device, function) = crate::devfn_parts(devfn);
        Self::new(bus, device, function)
    }

    /// Return a typed config-space overlay for this device.
    ///
    /// # Safety
    ///
    /// The caller must ensure that the bound mapping (or global ECAM) is stable, this BDF is
    /// present, `T` is a valid `register_structs!` overlay for PCI config
    /// space, and each accessed register is safe to manipulate through typed
    /// volatile register methods. Do not use typed overlays for BAR sizing,
    /// write-1-to-clear status handling, capability traversal, or exact-write
    /// errata sequences unless the replacement has been proven equivalent.
    #[inline]
    pub unsafe fn regs<T>(&self) -> &'static T {
        // SAFETY: guaranteed by the caller of this unsafe function.
        unsafe { &*(self.addr(0, 1) as *const T) }
    }

    /// Bind a `tock_registers::register_map!` handle rooted at byte 0 of this
    /// function's 4 KiB ECAM configuration space, bounds-checked against
    /// `S::SIZE`.
    ///
    /// # Safety
    ///
    /// Same ownership, presence, and exact-width MMIO requirements as
    /// [`Self::regs`], and `S` must accurately describe this function's ECAM
    /// layout.
    #[inline]
    pub unsafe fn reg_map<S>(&self) -> S
    where
        S: tock_registers::Span<Address = fstart_core::mmio::MmioBus>,
    {
        const {
            assert!(S::SIZE <= FUNCTION_CONFIG_BYTES);
        }
        let bus = fstart_core::mmio::MmioBus::from_addr(self.addr(0, S::SIZE));
        // SAFETY: `S::SIZE <= FUNCTION_CONFIG_BYTES` is checked at compile time,
        // `self.addr(0, S::SIZE)` validates the mapped window, and the caller
        // guarantees `S` matches this function's config layout.
        unsafe { S::with_addr(bus) }
    }

    /// One config register of this function as a `Copy` tock register, for
    /// composite registers such as `fstart_core::indexed::Indexed` (an
    /// index/data pair in config space).
    ///
    /// # Safety
    ///
    /// The caller owns the register as with the typed accessors; `reg` is
    /// naturally aligned for `T`. Accesses are plain volatile MMIO, so not
    /// for AMD config space, which requires the access paths of `access`.
    #[inline]
    pub unsafe fn register<T, R>(&self, reg: u16) -> fstart_core::mmio::MmioRegister<T, R>
    where
        T: tock_registers::UIntLike,
        R: tock_registers::RegisterLongName,
    {
        let address = self
            .register_address(reg, core::mem::size_of::<T>())
            .expect("invalid or unmapped ECAM register");
        // SAFETY: a mapped, aligned register of this function; the caller's
        // contract covers ownership.
        unsafe { fstart_core::mmio::MmioRegister::new(address) }
    }

    /// Fallible typed register binding for fail-stop/permanent owners which
    /// must not pull panic formatting or load-address-dependent metadata into
    /// a relocatable image. Same width, alignment and mapping checks as
    /// `register`; `None` is NOT an all-ones hardware read or success.
    ///
    /// # Safety
    /// Same register ownership and plain-MMIO requirements as `register`.
    #[inline]
    pub unsafe fn try_register<T, R>(
        &self,
        reg: u16,
    ) -> Option<fstart_core::mmio::MmioRegister<T, R>>
    where
        T: tock_registers::UIntLike,
        R: tock_registers::RegisterLongName,
    {
        let address = self.register_address(reg, core::mem::size_of::<T>())?;
        // SAFETY: checked mapped span, caller owns its hardware semantics.
        Some(unsafe { fstart_core::mmio::MmioRegister::new(address) })
    }

    /// Load a word at its exact byte offset using one x86 instruction.
    /// Returns `None` for an unmapped or out-of-function span; does not round
    /// the offset down. CPU/chipset splitting means this need not be atomic.
    ///
    /// # Safety
    /// The mapping must remain live and the device must support the complete
    /// possibly unaligned access, including any split bus transactions.
    #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
    pub unsafe fn try_read16_unaligned(&self, reg: u16) -> Option<u16> {
        let addr = self.span_address(reg, 2)?;
        // SAFETY: caller permits this exact access; the entire span is checked.
        Some(unsafe { access::read16(addr) })
    }

    /// Store a word at its exact byte offset using one x86 instruction.
    /// Returns `None` for an unmapped or out-of-function span; does not round
    /// the offset down. CPU/chipset splitting means this need not be atomic.
    ///
    /// # Safety
    /// The mapping must remain live and the device must support the complete
    /// possibly unaligned write, including effects on neighboring registers
    /// and any split bus transactions.
    #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
    pub unsafe fn try_write16_unaligned(&self, reg: u16, val: u16) -> Option<()> {
        let addr = self.span_address(reg, 2)?;
        // SAFETY: caller permits this exact access; the entire span is checked.
        unsafe { access::write16(addr, val) };
        Some(())
    }

    /// Load a dword at its exact byte offset using one x86 instruction.
    /// Returns `None` for an unmapped or out-of-function span; does not round
    /// the offset down. CPU/chipset splitting means this need not be atomic.
    ///
    /// # Safety
    /// The mapping must remain live and the device must support the complete
    /// possibly unaligned access, including any split bus transactions.
    #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
    pub unsafe fn try_read32_unaligned(&self, reg: u16) -> Option<u32> {
        let addr = self.span_address(reg, 4)?;
        // SAFETY: caller permits this exact access; the entire span is checked.
        Some(unsafe { access::read32(addr) })
    }

    /// Store a dword at its exact byte offset using one x86 instruction.
    /// Returns `None` for an unmapped or out-of-function span; does not round
    /// the offset down. CPU/chipset splitting means this need not be atomic.
    ///
    /// # Safety
    /// The mapping must remain live and the device must support the complete
    /// possibly unaligned write, including effects on neighboring registers
    /// and any split bus transactions.
    #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
    pub unsafe fn try_write32_unaligned(&self, reg: u16, val: u32) -> Option<()> {
        let addr = self.span_address(reg, 4)?;
        // SAFETY: caller permits this exact access; the entire span is checked.
        unsafe { access::write32(addr, val) };
        Some(())
    }
}

impl<R: EcamReads> EcamDevice<R> {
    /// Bind a function within a bounded root mapping without constructing the
    /// PCI resource allocator. The segment's bus-zero base is retained even
    /// when only a nonzero-bus prefix is mapped, as in PciEcam.
    pub fn from_root(
        root: crate::PciRootInfo,
        mapped_bytes: usize,
        address: PciAddress,
    ) -> Option<Self> {
        if root.bus_end < root.bus_start
            || address.segment() != root.segment
            || !(root.bus_start..=root.bus_end).contains(&address.bus())
        {
            return None;
        }
        let offset = function_offset(address);
        let relative = offset.checked_sub(usize::from(root.bus_start) << 20)?;
        if relative.checked_add(FUNCTION_CONFIG_BYTES)? > mapped_bytes {
            return None;
        }
        let config_base = usize::try_from(root.ecam_base).ok()?.checked_add(offset)?;
        config_base.checked_add(FUNCTION_CONFIG_BYTES - 1)?;
        Some(Self::at_config_base(address, config_base))
    }

    /// Return the PCI function address.
    #[inline]
    pub fn address(&self) -> PciAddress {
        self.address
    }

    /// Return the PCI vendor ID.
    #[inline]
    pub fn vendor_id(&self) -> u16 {
        self.read16(0x00)
    }

    /// Return the PCI device ID.
    #[inline]
    pub fn device_id(&self) -> u16 {
        self.read16(0x02)
    }

    /// Return the revision ID.
    #[inline]
    pub fn revision_id(&self) -> u8 {
        self.read8(crate::config::PCI_CLASS_REVISION)
    }

    /// Whether this PCI function is present.
    #[inline]
    pub fn is_present(&self) -> bool {
        self.vendor_id() != 0xffff
    }

    /// Return the bus number.
    #[inline]
    pub fn bus(&self) -> u8 {
        self.address.bus()
    }

    /// Return the device number.
    #[inline]
    pub fn dev(&self) -> u8 {
        self.address.device()
    }

    /// Return the function number.
    #[inline]
    pub fn func(&self) -> u8 {
        self.address.function()
    }

    /// Bind a function already validated by its owning ECAM region.
    pub(crate) fn at_config_base(address: PciAddress, config_base: usize) -> Self {
        Self {
            address,
            config_base: Some(config_base),
            reads: PhantomData,
        }
    }

    fn register_address(&self, reg: u16, width: usize) -> Option<usize> {
        if usize::from(reg) % width != 0 {
            return None;
        }
        self.span_address(reg, width)
    }

    fn span_address(&self, reg: u16, width: usize) -> Option<usize> {
        let offset = usize::from(reg);
        if offset.checked_add(width)? > FUNCTION_CONFIG_BYTES {
            return None;
        }
        let base = match self.config_base {
            Some(base) => base,
            None => global_address(
                BASE.load(Ordering::Acquire),
                SEGMENTS.load(Ordering::Acquire),
                self.address,
            )?,
        };
        let address = base.checked_add(offset)?;
        address.checked_add(width.checked_sub(1)?)?;
        Some(address)
    }

    fn addr(&self, reg: u16, width: usize) -> usize {
        self.register_address(reg, width)
            .expect("invalid or unmapped ECAM register")
    }

    /// Return the PCI header layout type (bits 6:0 of `PCI_HEADER_TYPE`).
    #[inline]
    pub fn header_type(&self) -> u8 {
        use crate::config::PCI_HEADER_TYPE;
        self.read8(PCI_HEADER_TYPE) & 0x7f
    }

    /// Return whether bit 7 (`PCI_HEADER_TYPE_MULTI_FUNC`) is set.
    #[inline]
    pub fn is_multifunction(&self) -> bool {
        use crate::config::{PCI_HEADER_TYPE, PCI_HEADER_TYPE_MULTI_FUNC};
        self.read8(PCI_HEADER_TYPE) & PCI_HEADER_TYPE_MULTI_FUNC != 0
    }

    /// Return the secondary bus number (`1..=0xfe`) if `self` is present,
    /// has a Type 1 bridge header, and its secondary bus is neither unassigned
    /// (`0`) nor master-abort (`0xff`).
    #[inline]
    pub fn secondary_bus(&self) -> Option<u8> {
        use crate::config::{PCI_HEADER_TYPE_BRIDGE, PCI_SECONDARY_BUS};
        if !self.is_present() || self.header_type() != PCI_HEADER_TYPE_BRIDGE {
            return None;
        }
        let secondary = self.read8(PCI_SECONDARY_BUS);
        if secondary == 0 || secondary == 0xff {
            None
        } else {
            Some(secondary)
        }
    }

    /// Find a conventional capability with bounded, cycle-checked traversal.
    ///
    /// Returns `Ok(None)` when the function is absent, has a header type
    /// other than Type 0/1, does not advertise a capability list, or ends
    /// cleanly at `0` without `id`. Every nonzero pointer must be aligned,
    /// unvisited and in `0x40..=last`. Use `0xfc` for header-only access.
    pub fn try_find_capability(
        &self,
        id: u8,
        last: u8,
    ) -> Result<Option<u16>, CapabilityListError> {
        use crate::config::{PCI_CAPABILITIES_PTR, PCI_STATUS, PCI_STATUS_BITS};
        if !self.is_present()
            || self.header_type() > 1
            || !PCI_STATUS_BITS::CAPABILITIES_LIST.is_set(self.read16(PCI_STATUS))
        {
            return Ok(None);
        }
        let mut pointer = self.read8(PCI_CAPABILITIES_PTR);
        let mut seen = 0u64;
        while pointer != 0 {
            if !(0x40..=last).contains(&pointer) || pointer & 3 != 0 {
                return Err(CapabilityListError::InvalidPointer(pointer));
            }
            let bit = 1u64 << (pointer / 4);
            if seen & bit != 0 {
                return Err(CapabilityListError::Cycle(pointer));
            }
            seen |= bit;
            if self.read8(u16::from(pointer)) == id {
                return Ok(Some(u16::from(pointer)));
            }
            pointer = self.read8(u16::from(pointer) + 1);
        }
        Ok(None)
    }

    /// Find a conventional capability with bounded, cycle-checked traversal.
    /// Returns `None` for an absent or malformed list; never follows it into
    /// ECAM extended capability space or beyond the function's mapping.
    pub fn find_capability(&self, id: u8) -> Option<u16> {
        self.try_find_capability(id, 0xfc).ok().flatten()
    }

    /// The PCI Express capability: its offset and its Capabilities word,
    /// which says what kind of port or endpoint this function is.
    pub fn pcie_capability(&self) -> Option<(u16, PcieFlags)> {
        let cap = self.find_capability(PCI_CAP_ID_PCIE)?;
        Some((cap, PcieFlags::new(self.read16(cap + PCI_EXP_FLAGS))))
    }

    /// The PCIe extended capabilities of this function, in list order, as
    /// `(offset, header)`: a bounded walk from 0x100 that stops at an empty
    /// or all-ones header, a misaligned or out-of-range pointer, or a cycle.
    pub fn ext_capabilities(&self) -> ExtCapabilities<'_, R> {
        ExtCapabilities {
            device: self,
            offset: if self.is_present() { 0x100 } else { 0 },
            seen: [0; 16],
        }
    }

    /// Find the first PCIe extended capability `id` (the header's low 16 bits).
    /// A returned header offset does not prove the capability body's length.
    pub fn find_extended_capability(&self, id: u16) -> Option<u16> {
        self.ext_capabilities()
            .find(|&(_, header)| header as u16 == id)
            .map(|(offset, _)| offset)
    }

    /// Find a Designated Vendor-Specific Extended Capability (ID 0x23) of
    /// `vendor` with DVSEC ID `id` whose declared span fits in config space
    /// and holds at least `min_bytes` (including the DVSEC headers). A next
    /// pointer into its own span is a malformed list.
    pub fn find_dvsec(&self, vendor: u16, id: u16, min_bytes: u16) -> Option<u16> {
        self.ext_capabilities().find_map(|(offset, header)| {
            if header as u16 != EXT_CAP_DVSEC || offset > 0xff4 {
                return None;
            }
            let next = (header >> 20) as u16;
            let dvsec = self.read32(offset + 4);
            let bytes = (dvsec >> 20) as u16;
            let end = offset + bytes;
            (dvsec as u16 == vendor
                && bytes >= min_bytes.max(12)
                && usize::from(end) <= FUNCTION_CONFIG_BYTES
                && !(offset..end).contains(&next)
                && self.read16(offset + 8) == id)
                .then_some(offset)
        })
    }
    /// Read a 32-bit PCI config register.
    #[inline]
    pub fn read32(&self, reg: u16) -> u32 {
        self.try_read32(reg)
            .expect("invalid or unmapped ECAM dword")
    }

    /// Write a 32-bit PCI config register.
    #[inline]
    pub fn write32(&self, reg: u16, val: u32) {
        self.try_write32(reg, val)
            .expect("invalid or unmapped ECAM dword");
    }

    /// Read a 16-bit PCI config register.
    #[inline]
    pub fn read16(&self, reg: u16) -> u16 {
        self.try_read16(reg).expect("invalid or unmapped ECAM word")
    }

    /// Write a 16-bit PCI config register.
    #[inline]
    pub fn write16(&self, reg: u16, val: u16) {
        self.try_write16(reg, val)
            .expect("invalid or unmapped ECAM word");
    }

    /// Read an 8-bit PCI config register.
    #[inline]
    pub fn read8(&self, reg: u16) -> u8 {
        self.try_read8(reg).expect("invalid or unmapped ECAM byte")
    }

    /// Write an 8-bit PCI config register.
    #[inline]
    pub fn write8(&self, reg: u16, val: u8) {
        self.try_write8(reg, val)
            .expect("invalid or unmapped ECAM byte");
    }

    /// Fallible accesses distinguish invalid/unmapped registers from hardware
    /// returning all ones for an absent function. Each uses its exact width,
    /// except for the reads of a window with [`DwordReads`].
    pub fn try_read8(&self, reg: u16) -> Option<u8> {
        R::read8(self, reg)
    }

    pub fn try_read16(&self, reg: u16) -> Option<u16> {
        R::read16(self, reg)
    }

    pub fn try_read32(&self, reg: u16) -> Option<u32> {
        let addr = self.register_address(reg, 4)?;
        // SAFETY: mapped and aligned register within this function.
        Some(unsafe { access::read32(addr) })
    }

    pub fn try_write8(&self, reg: u16, val: u8) -> Option<()> {
        let addr = self.register_address(reg, 1)?;
        // SAFETY: the owning region validated this mapped function.
        unsafe { access::write8(addr, val) };
        Some(())
    }

    pub fn try_write16(&self, reg: u16, val: u16) -> Option<()> {
        let addr = self.register_address(reg, 2)?;
        // SAFETY: mapped and aligned register within this function.
        unsafe { access::write16(addr, val) };
        Some(())
    }

    pub fn try_write32(&self, reg: u16, val: u32) -> Option<()> {
        let addr = self.register_address(reg, 4)?;
        // SAFETY: mapped and aligned register within this function.
        unsafe { access::write32(addr, val) };
        Some(())
    }

    /// Read-modify-write: `reg = (reg & mask) | set`.
    #[inline]
    pub fn modify32(&self, reg: u16, mask: u32, set: u32) {
        let v = self.read32(reg);
        self.write32(reg, (v & mask) | set);
    }

    /// OR bits into a 32-bit register.
    #[inline]
    pub fn or32(&self, reg: u16, bits: u32) {
        self.modify32(reg, !0, bits);
    }

    /// AND bits out of an 8-bit register.
    #[inline]
    pub fn and8(&self, reg: u16, mask: u8) {
        let v = self.read8(reg);
        self.write8(reg, v & mask);
    }

    /// OR bits into an 8-bit register.
    #[inline]
    pub fn or8(&self, reg: u16, bits: u8) {
        let v = self.read8(reg);
        self.write8(reg, v | bits);
    }

    /// OR bits into a 16-bit register.
    #[inline]
    pub fn or16(&self, reg: u16, bits: u16) {
        let v = self.read16(reg);
        self.write16(reg, v | bits);
    }

    /// AND mask a 16-bit register.
    #[inline]
    pub fn and16(&self, reg: u16, mask: u16) {
        let v = self.read16(reg);
        self.write16(reg, v & mask);
    }

    /// AND mask a 32-bit register.
    #[inline]
    pub fn and32(&self, reg: u16, mask: u32) {
        let v = self.read32(reg);
        self.write32(reg, v & mask);
    }

    /// AND-then-OR an 8-bit register.
    #[inline]
    pub fn and8_or8(&self, reg: u16, mask: u8, bits: u8) {
        let v = self.read8(reg);
        self.write8(reg, (v & mask) | bits);
    }

    /// Program the subsystem vendor/device dword (vendor in the low half),
    /// like coreboot `pci_dev_set_subsystem()`: type-0 headers at 0x2c,
    /// bridges through their SSVID capability. Returns whether a register
    /// was found; the registers are often write-once.
    pub fn set_subsystem(&self, id: u32) -> bool {
        let offset = match self.header_type() {
            0 => Some(0x2c),
            1 => self.find_capability(PCI_CAP_ID_SSVID).map(|cap| cap + 4),
            _ => None,
        };
        offset.inspect(|offset| self.write32(*offset, id)).is_some()
    }

    /// Physical base of the memory BAR at `reg` as PCI enumeration assigned
    /// it, or `None` when the window is unassigned or an I/O BAR.
    ///
    /// Drivers that run after resource allocation must consume the
    /// allocator's assignment rather than re-programming a fixed address:
    /// the allocator has already laid the window out among every other
    /// device, and a driver-chosen base may alias a neighbour.
    pub fn memory_bar(&self, reg: u16) -> Option<u64> {
        const IO_SPACE: u32 = 1 << 0;
        const TYPE_64: u32 = 0b10 << 1;
        const TYPE_MASK: u32 = 0b11 << 1;
        let low = self.read32(reg);
        if low & IO_SPACE != 0 {
            return None;
        }
        let high = if low & TYPE_MASK == TYPE_64 {
            u64::from(self.read32(reg + 4)) << 32
        } else {
            0
        };
        let base = high | u64::from(low & !0xf);
        (base != 0).then_some(base)
    }
}

/// Why a conventional PCI capability list walk failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CapabilityListError {
    /// A nonzero capability pointer was out of range or not dword-aligned.
    InvalidPointer(u8),
    /// The capability list repeated a visited offset.
    Cycle(u8),
}

/// PCIe extended capability ID of a Designated Vendor-Specific Extended
/// Capability (PCIe 6.0 §7.9.6).
pub const EXT_CAP_DVSEC: u16 = 0x23;

/// The walk of [`EcamDevice::ext_capabilities`].
pub struct ExtCapabilities<'a, R: EcamReads = ExactReads> {
    device: &'a EcamDevice<R>,
    offset: u16,
    /// One bit per dword of extended configuration space already visited.
    seen: [u64; 16],
}

impl<R: EcamReads> Iterator for ExtCapabilities<'_, R> {
    type Item = (u16, u32);

    fn next(&mut self) -> Option<(u16, u32)> {
        let offset = self.offset;
        if !(0x100..=0xffc).contains(&offset) || offset & 3 != 0 {
            return None;
        }
        let dword = usize::from(offset / 4);
        let (slot, bit) = (&mut self.seen[dword / 64], 1u64 << (dword % 64));
        if *slot & bit != 0 {
            self.offset = 0;
            return None;
        }
        *slot |= bit;
        let header = self.device.read32(offset);
        // 0: no list at 0x100, or a last capability of ID 0 elsewhere; a
        // null capability (ID 0) with a next pointer is walked through.
        if matches!(header, 0 | u32::MAX) {
            self.offset = 0;
            return None;
        }
        self.offset = (header >> 20) as u16;
        Some((offset, header))
    }
}

/// Config access to any function of the global ECAM window's segments
/// (see [`init`], [`init_segments`]), for chipset code that addresses
/// several functions.
#[derive(Debug, Clone, Copy, Default)]
pub struct GlobalEcam;

impl ConfigRegionAccess for GlobalEcam {
    unsafe fn read(&self, address: PciAddress, offset: u16) -> u32 {
        EcamDevice::new_address(address).read32(offset)
    }

    unsafe fn write(&self, address: PciAddress, offset: u16, value: u32) {
        EcamDevice::new_address(address).write32(offset, value)
    }
}

/// Config-space accesses.
///
/// AMD requires MMIO configuration accesses to use AL/AX/EAX (OSRR 56255
/// §2.1.4.1), so on x86 every ECAM access is one `mov` through the
/// accumulator, as Linux does in `mmio_config_*`. Each access is a single
/// instruction of its exact width, also for the explicitly unaligned spans,
/// with the same `mfence` ordering as `fstart_core::mmio`.
#[cfg(all(not(any(miri, kani)), any(target_arch = "x86", target_arch = "x86_64")))]
mod access {
    use core::arch::asm;

    // SAFETY (all): the caller provides a mapped config register covering
    // the complete access width.
    pub(super) unsafe fn read8(addr: usize) -> u8 {
        let value;
        unsafe {
            asm!("mov al, byte ptr [{addr}]", "mfence", addr = in(reg) addr, out("al") value,
                options(nostack, preserves_flags));
        }
        value
    }
    pub(super) unsafe fn read16(addr: usize) -> u16 {
        let value;
        unsafe {
            asm!("mov ax, word ptr [{addr}]", "mfence", addr = in(reg) addr, out("ax") value,
                options(nostack, preserves_flags));
        }
        value
    }
    pub(super) unsafe fn read32(addr: usize) -> u32 {
        let value;
        unsafe {
            asm!("mov eax, dword ptr [{addr}]", "mfence", addr = in(reg) addr, out("eax") value,
                options(nostack, preserves_flags));
        }
        value
    }
    pub(super) unsafe fn write8(addr: usize, value: u8) {
        unsafe {
            asm!("mfence", "mov byte ptr [{addr}], al", "mfence", addr = in(reg) addr, in("al") value,
                options(nostack, preserves_flags));
        }
    }
    pub(super) unsafe fn write16(addr: usize, value: u16) {
        unsafe {
            asm!("mfence", "mov word ptr [{addr}], ax", "mfence", addr = in(reg) addr, in("ax") value,
                options(nostack, preserves_flags));
        }
    }
    pub(super) unsafe fn write32(addr: usize, value: u32) {
        unsafe {
            asm!("mfence", "mov dword ptr [{addr}], eax", "mfence", addr = in(reg) addr, in("eax") value,
                options(nostack, preserves_flags));
        }
    }
}

#[cfg(not(any(target_arch = "x86", target_arch = "x86_64")))]
mod access {
    use fstart_core::mmio;
    // SAFETY (all): the caller provides a mapped, aligned config register.
    pub(super) unsafe fn read8(addr: usize) -> u8 {
        unsafe { mmio::read8(addr as *const u8) }
    }
    pub(super) unsafe fn read16(addr: usize) -> u16 {
        unsafe { mmio::read16(addr as *const u16) }
    }
    pub(super) unsafe fn read32(addr: usize) -> u32 {
        unsafe { mmio::read32(addr as *const u32) }
    }
    pub(super) unsafe fn write8(addr: usize, value: u8) {
        unsafe { mmio::write8(addr as *mut u8, value) }
    }
    pub(super) unsafe fn write16(addr: usize, value: u16) {
        unsafe { mmio::write16(addr as *mut u16, value) }
    }
    pub(super) unsafe fn write32(addr: usize, value: u32) {
        unsafe { mmio::write32(addr as *mut u32, value) }
    }
}

/// Under Miri and Kani, which run no assembly, the x86 accesses go through
/// `fstart_core::mmio`, whose fallbacks treat config space as the test's RAM
/// at the exact width, aligned or not.
#[cfg(all(any(miri, kani), any(target_arch = "x86", target_arch = "x86_64")))]
mod access {
    use fstart_core::mmio;
    // SAFETY (all): the caller provides a live allocation covering the
    // complete access width.
    pub(super) unsafe fn read8(addr: usize) -> u8 {
        unsafe { mmio::read8(addr as *const u8) }
    }
    pub(super) unsafe fn read16(addr: usize) -> u16 {
        unsafe { mmio::read16_unaligned(addr as *const u8) }
    }
    pub(super) unsafe fn read32(addr: usize) -> u32 {
        unsafe { mmio::read32_unaligned(addr as *const u8) }
    }
    pub(super) unsafe fn write8(addr: usize, value: u8) {
        unsafe { mmio::write8(addr as *mut u8, value) }
    }
    pub(super) unsafe fn write16(addr: usize, value: u16) {
        unsafe { mmio::write16_unaligned(addr as *mut u8, value) }
    }
    pub(super) unsafe fn write32(addr: usize, value: u32) {
        unsafe { mmio::write32_unaligned(addr as *mut u8, value) }
    }
}

impl<R: EcamReads> ConfigRegionAccess for EcamDevice<R> {
    unsafe fn read(&self, address: PciAddress, offset: u16) -> u32 {
        assert_eq!(
            address, self.address,
            "device accessor used for another PCI function"
        );
        self.read32(offset)
    }

    unsafe fn write(&self, address: PciAddress, offset: u16, value: u32) {
        assert_eq!(
            address, self.address,
            "device accessor used for another PCI function"
        );
        self.write32(offset, value)
    }
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;

    /// `init` sets the process-wide ECAM base, and the tests free the memory
    /// behind it: tests that call it must not overlap.
    static ECAM: std::sync::Mutex<()> = std::sync::Mutex::new(());

    #[test]
    fn subsystem_ids_use_header_type_and_bounded_ssvid_walk() {
        let _ecam = ECAM.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        use std::alloc::{Layout, alloc_zeroed, dealloc};
        // Bus 0 needs 1 MiB of ECAM, 1 MiB aligned (init masks the base).
        let layout = Layout::from_size_align(1 << 20, 1 << 20).unwrap();
        let memory = unsafe { alloc_zeroed(layout) };
        assert!(!memory.is_null());
        init(memory as usize);
        let endpoint = EcamDevice::new(0, 1, 0);
        assert!(endpoint.set_subsystem(0x20f2_17aa));
        assert_eq!(endpoint.read32(0x2c), 0x20f2_17aa);

        let bridge = EcamDevice::new(0, 2, 0);
        bridge.write8(0x0e, 0x81);
        assert!(!bridge.set_subsystem(1)); // no capability list
        bridge.write16(0x06, 1 << 4);
        bridge.write8(0x34, 0x40);
        bridge.write16(0x40, 0x9010); // PCIe -> SSVID
        bridge.write16(0x90, 0x000d);
        assert_eq!(bridge.find_capability(0x0d), Some(0x90));
        assert!(bridge.set_subsystem(0x20f3_17aa));
        assert_eq!(bridge.read32(0x94), 0x20f3_17aa);
        bridge.write8(0x91, 0x40); // cycle without SSVID
        bridge.write8(0x90, 0x05);
        assert_eq!(bridge.find_capability(0x0d), None);
        init(0);
        unsafe { dealloc(memory, layout) };
    }

    /// Segment `s` of a window is `s * 256 MiB` above its base; a segment
    /// the window does not have, or no window, is unmapped.
    #[test]
    fn segments_are_256_mib_slices_of_the_window() {
        let base = 0x1000_0000_0000usize;
        let at = |segment, bus, device, function| {
            global_address(base, 2, PciAddress::new(segment, bus, device, function))
        };
        assert_eq!(at(0, 0, 0, 0), Some(base));
        assert_eq!(at(0, 0xff, 0x1f, 7), Some(base + 0x0fff_f000));
        assert_eq!(at(1, 0, 0, 0), Some(base + 0x1000_0000));
        assert_eq!(
            at(1, 0x42, 1, 2),
            Some(base + 0x1000_0000 + (0x42 << 20 | 1 << 15 | 2 << 12))
        );
        assert_eq!(at(2, 0, 0, 0), None);
        assert_eq!(global_address(0, 2, PciAddress::new(0, 0, 0, 0)), None);
        assert_eq!(global_address(base, 1, PciAddress::new(1, 0, 0, 0)), None);
    }

    #[test]
    fn extended_capability_walk_follows_gaps_and_rejects_cycles_and_bad_links() {
        let _ecam = ECAM.lock().unwrap_or_else(|p| p.into_inner());
        use std::alloc::{Layout, alloc_zeroed, dealloc};
        let layout = Layout::from_size_align(1 << 20, 1 << 20).unwrap();
        let memory = unsafe { alloc_zeroed(layout) };
        assert!(!memory.is_null());
        init(memory as usize);
        let dev = EcamDevice::new(0, 3, 0);
        dev.write32(0x100, 0x24010001); // AER -> non-adjacent L1SS
        dev.write32(0x240, 0x0001001e);
        assert_eq!(dev.find_extended_capability(0x1e), Some(0x240));
        // Null capability (ID 0) with a next pointer does not terminate the list.
        dev.write32(0x100, 0x24000000);
        assert_eq!(dev.find_extended_capability(0x1e), Some(0x240));
        // Absent function has no extended capability list.
        dev.write16(0, u16::MAX);
        assert_eq!(dev.find_extended_capability(0x1e), None);
        dev.write16(0, 0x8086);
        for bad in [0x1001000d, 0x2411000d, 0x0801000d] {
            dev.write32(0x240, bad);
            assert_eq!(dev.find_extended_capability(0x1e), None);
        }
        init(0);
        unsafe { dealloc(memory, layout) };
    }

    #[test]
    fn capability_walk_is_bounded() {
        let _ecam = ECAM.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        use std::alloc::{Layout, alloc_zeroed, dealloc};
        // Bus 0 needs 1 MiB of ECAM, 1 MiB aligned (init masks the base).
        let layout = Layout::from_size_align(1 << 20, 1 << 20).unwrap();
        let memory = unsafe { alloc_zeroed(layout) };
        assert!(!memory.is_null());
        init(memory as usize);
        let device = EcamDevice::new(0, 3, 0);
        assert_eq!(device.find_capability(0x0a), None); // no capability list
        device.write16(0x06, 1 << 4);
        device.write8(0x34, 0x50);
        device.write16(0x50, 0x5801); // PM -> debug port
        device.write16(0x58, 0x000a);
        assert_eq!(device.find_capability(0x0a), Some(0x58));
        device.write8(0x59, 0x50); // cycle without the capability
        device.write8(0x58, 0x05);
        assert_eq!(device.find_capability(0x0a), None);
        init(0);
        unsafe { dealloc(memory, layout) };
    }
}
