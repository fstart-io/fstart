//! Typed C2P command buffers (PSP_APOB §3.3, §3.4).
//!
//! Every buffer starts with an 8-byte header `{size, status}`; `size`
//! counts the header. AGESA builds them zeroed and 32-byte aligned
//! (DXE `and rbx, ~0x1f`), which [`C2pBuffer`] reproduces.

use zerocopy::{FromBytes, Immutable, IntoBytes, KnownLayout};

use super::Variant;

/// Buffer header.
#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, FromBytes, IntoBytes, Immutable, KnownLayout,
)]
#[repr(C)]
pub struct Header {
    /// Total buffer size including this header.
    pub size: u32,
    /// Command status written back by the PSP (Rome: by the sender).
    pub status: u32,
}

/// A C2P request body: the bytes after the header.
pub trait Command: Copy + FromBytes + IntoBytes + Immutable {
    /// C2P command id.
    const ID: u8;
    /// AGESA's name for it.
    const NAME: &'static str;

    /// Whether a donor of `generation` sends this command; the mailbox
    /// refuses the others.
    fn supported(generation: Variant) -> bool;
}

/// A command buffer as the PSP reads it.
#[derive(Debug, Clone, Copy)]
#[repr(C, align(32))]
pub struct C2pBuffer<C> {
    pub header: Header,
    pub request: C,
}

impl<C: Command> C2pBuffer<C> {
    pub fn new(request: C) -> Self {
        Self {
            header: Header {
                size: (size_of::<Header>() + size_of::<C>()) as u32,
                status: 0,
            },
            request,
        }
    }
}

/// A header-only command in the 32-byte default buffer of the native RV
/// and ZP flows: header, a value the PSP may answer in, and zeros. SP3's
/// AGESA sends the bare header.
#[derive(Debug, Clone, Copy, PartialEq, Eq, FromBytes, IntoBytes, Immutable, KnownLayout)]
#[repr(C)]
pub struct Default32<C> {
    command: core::marker::PhantomData<C>,
    pub value: zerocopy::little_endian::U32,
    reserved: [u8; 20],
}
impl<C: Command> Default32<C> {
    pub const fn new() -> Self {
        Self {
            command: core::marker::PhantomData,
            value: zerocopy::little_endian::U32::ZERO,
            reserved: [0; 20],
        }
    }
}
impl<C: Command> Default for Default32<C> {
    fn default() -> Self {
        Self::new()
    }
}
impl<C: Command> Command for Default32<C> {
    const ID: u8 = C::ID;
    const NAME: &'static str = C::NAME;
    fn supported(generation: Variant) -> bool {
        C::supported(generation)
    }
}

macro_rules! header_only {
    ($(#[$doc:meta])* $name:ident = $id:literal, $agesa:literal, |$g:ident| $supported:expr) => {
        $(#[$doc])*
        #[derive(Debug, Clone, Copy, Default, PartialEq, Eq, FromBytes, IntoBytes, Immutable, KnownLayout)]
        #[repr(C)]
        pub struct $name;

        impl Command for $name {
            const ID: u8 = $id;
            const NAME: &'static str = $agesa;

            fn supported($g: Variant) -> bool {
                $supported
            }
        }
    };
}

header_only!(
    /// ReadyToBoot ("ExitBootServices"): afterwards the PSP accepts
    /// commands from SMM only. All gens; Rome skips it when PCD 0xbf (KVM
    /// PSP message) is set, default FALSE (PSP_APOB §3.3).
    BootDone = 0x06,
    "BootDone",
    |_g| true
);
header_only!(
    /// Lock the DF registers; AGESA sends it at PciEnumerationComplete,
    /// after the last DF write (PSP_APOB §3.3).
    LockDfReg = 0x1b,
    "LockDFReg",
    |_g| true
);
header_only!(
    /// SMM is locked: the RS SoCs' PSP DXE driver (AmdPspDxeV2Rs, sp5
    /// `closure-runtime/lifecycle`, `PspOnSmmReadyToLock` `26C8`/`2894`)
    /// sends it from its DxeSmmReadyToLock notification, after LockDFReg
    /// and before ReadyToBoot, header only. Milan's AmdPspDxeV2Ssp does not
    /// have it.
    SmmLock = 0x6c,
    "SmmLock",
    |g| g == Variant::Gn
);
header_only!(
    /// Naples only, from the SMM capsule hook (PSP_APOB §3.3).
    ClearSmmLock = 0x1c,
    "ClearSmmLock",
    |g| g == Variant::Zp
);
header_only!(
    /// Milan FCH lock, sent from the SW SMI 0xD2 handler with the SMM flag
    /// set (FCH_SP3 §SMM; FchHuashanSmmInit, decompiler-only). The handler
    /// sends 0x30 and [`LockFchReg3a`] under separate gates, both logged as
    /// "LockFCHReg".
    LockFchReg = 0x30,
    "LockFCHReg",
    |g| g == Variant::Gn
);
header_only!(
    /// The second "LockFCHReg" command of the Milan D2 handler (see
    /// [`LockFchReg`]); its gate flag was not traced.
    LockFchReg3a = 0x3a,
    "LockFCHReg",
    |g| g == Variant::Gn
);
header_only!(
    /// Milan ReadyToBoot when DRTM is off: sent only if a TPM answers at
    /// `0xfed40000` (dword != 0xffffffff) (PSP_APOB §3.3).
    ResetTpmEstablishment = 0x61,
    "ResetTpmEstablishment",
    |g| g == Variant::Gn
);

/// A register the PSP touches to raise or check its SMI (SmmInfo).
#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, FromBytes, IntoBytes, Immutable, KnownLayout,
)]
#[repr(C)]
pub struct SmmRegister {
    pub address: u64,
    /// 1 = memory (the only value AGESA uses).
    pub address_type: u32,
    /// 2 = dword (the only value AGESA uses).
    pub width: u32,
    /// Trigger: AND mask; check: mask.
    pub mask: u32,
    /// Trigger: OR value; check: expected value under `mask`.
    pub value: u32,
}

impl SmmRegister {
    const MEMORY: u32 = 1;
    const DWORD: u32 = 2;

    const fn mem32(address: u64, mask: u32, value: u32) -> Self {
        Self {
            address,
            address_type: Self::MEMORY,
            width: Self::DWORD,
            mask,
            value,
        }
    }
}

/// FCH SmiTrig0 (`SMI_REG + 0x98`).
pub const FCH_SMI_TRIGGER0: u64 = 0xfed8_0298;
/// FCH SmiControl for the PSP SMI (`SMI_REG + 0xa8`).
pub const FCH_SMI_CONTROL_PSP: u64 = 0xfed8_02a8;
/// The SMM flag byte inside the C2P SMM buffer page.
pub const SMM_FLAG_OFFSET: u64 = 0xc00;
/// P2C (PSP to CPU) buffer size AGESA allocates in SMRAM.
pub const P2C_BUFFER_SIZE: u64 = 0x2000;

/// SmmInfo (0x02): where SMRAM is, how the PSP raises its SMI and where the
/// SMM-side buffers are. Identical on every generation (PSP_APOB §3.4,
/// AmdPspP2CmboxV2Ssp `0x2068`, decompiler-only); header size 0x110.
#[derive(Debug, Clone, Copy, PartialEq, Eq, FromBytes, IntoBytes, Immutable, KnownLayout)]
#[repr(C)]
pub struct SmmInfo {
    /// `SMM_ADDR` (C001_0112) & `0xff_fffe_0000`.
    pub smm_base: u64,
    /// `SMM_MASK` (C001_0113), raw.
    pub smm_mask: u64,
    /// P2C buffer in SMRAM.
    pub p2c_buffer: u64,
    pub p2c_size: u64,
    /// How the PSP raises its SMI: SmiTrig0 AND ~BIT25, OR BIT25.
    pub trigger: SmmRegister,
    /// SmiEnb: BIT31 must read 0.
    pub smi_enable: SmmRegister,
    /// EOS: BIT28 must read 1.
    pub eos: SmmRegister,
    /// PSP SMI control: bits 3:2 must read 1 (SMI).
    pub psp_smi_control: SmmRegister,
    /// [`SmmInfo::new`] makes them memory/dword descriptors of 0; the RS
    /// donors (sp5 `reports/PSP_SMM_ABI.md` §2) and the die SoCs' flows
    /// send them zeroed.
    pub reserved: [SmmRegister; 5],
    /// The SMRAM page used for C2P commands from SMM.
    pub c2p_smm_buffer: u64,
    /// The SMM flag byte (`c2p_smm_buffer + 0xc00`).
    pub smm_flag: u64,
}

impl SmmInfo {
    /// The AGESA values; the FCH SMI registers are at the same addresses on
    /// every Family 17h FCH. `smm_addr`/`smm_mask` are the raw
    /// MSR values; `p2c_buffer` is [`P2C_BUFFER_SIZE`] bytes and
    /// `c2p_smm_buffer` one 4 KiB page, both in SMRAM.
    ///
    /// Before sending, AGESA clears SmiStatus1 bit 1 (`0xfed80284 |= 2`),
    /// SmiTrig0 BIT25 and sets SmiControl[0xa8] bits 3:2 to 1 (FCH).
    pub const fn new(smm_addr: u64, smm_mask: u64, p2c_buffer: u64, c2p_smm_buffer: u64) -> Self {
        Self {
            smm_base: smm_addr & 0xff_fffe_0000,
            smm_mask,
            p2c_buffer,
            p2c_size: P2C_BUFFER_SIZE,
            trigger: SmmRegister::mem32(FCH_SMI_TRIGGER0, !(1 << 25), 1 << 25),
            smi_enable: SmmRegister::mem32(FCH_SMI_TRIGGER0, 1 << 31, 0),
            eos: SmmRegister::mem32(FCH_SMI_TRIGGER0, 1 << 28, 1 << 28),
            psp_smi_control: SmmRegister::mem32(FCH_SMI_CONTROL_PSP, 0xc, 0x4),
            reserved: [SmmRegister::mem32(0, 0, 0); 5],
            c2p_smm_buffer,
            smm_flag: c2p_smm_buffer + SMM_FLAG_OFFSET,
        }
    }
}

impl Command for SmmInfo {
    const ID: u8 = 0x02;
    const NAME: &'static str = "SmmInfo";

    fn supported(_: Variant) -> bool {
        true
    }
}

/// SxInfo (0x03): sent from the S3-entry SMI with the SMM flag set.
#[derive(Debug, Clone, Copy, PartialEq, Eq, FromBytes, IntoBytes, Immutable, KnownLayout)]
#[repr(C)]
pub struct SxInfo {
    pub sleep_type: u8,
}

impl Command for SxInfo {
    const ID: u8 = 0x03;
    const NAME: &'static str = "SxInfo";

    fn supported(_: Variant) -> bool {
        true
    }
}

/// QueryCaps (0x05): capability dword returned at `+8`.
#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, FromBytes, IntoBytes, Immutable, KnownLayout,
)]
#[repr(C)]
pub struct QueryCaps {
    pub capabilities: u32,
}

impl Command for QueryCaps {
    const ID: u8 = 0x05;
    const NAME: &'static str = "QueryCaps";

    fn supported(_: Variant) -> bool {
        true
    }
}

/// PspCapsQuery (0x27): Milan's capability query, same layout as
/// [`QueryCaps`] (PeiV2Ssp `ffcf5164`).
#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, FromBytes, IntoBytes, Immutable, KnownLayout,
)]
#[repr(C)]
pub struct PspCapsQuery {
    pub capabilities: u32,
}

impl Command for PspCapsQuery {
    const ID: u8 = 0x27;
    const NAME: &'static str = "PspCapsQuery";

    fn supported(generation: Variant) -> bool {
        generation == Variant::Gn
    }
}

/// BiosDisablePsb (0x4a): `'DBSP'` at buffer `+0xc` (AmdPspPsbDisablePei,
/// instruction-checked on Milan). Irreversible PSB state change: only on an
/// explicit policy decision.
#[derive(Debug, Clone, Copy, PartialEq, Eq, FromBytes, IntoBytes, Immutable, KnownLayout)]
#[repr(C)]
pub struct BiosDisablePsb {
    pub reserved: u32,
    pub magic: u32,
}

impl BiosDisablePsb {
    pub const MAGIC: u32 = u32::from_le_bytes(*b"DBSP");

    pub const fn new() -> Self {
        Self {
            reserved: 0,
            magic: Self::MAGIC,
        }
    }
}

impl Default for BiosDisablePsb {
    fn default() -> Self {
        Self::new()
    }
}

impl Command for BiosDisablePsb {
    const ID: u8 = 0x4a;
    const NAME: &'static str = "BiosDisablePsb";

    fn supported(generation: Variant) -> bool {
        matches!(generation, Variant::Ssp | Variant::Gn)
    }
}

/// DisableDrtmCapability (0x62), data 1: Milan ReadyToBoot with the DRTM
/// virtual device off (PCD 0x4b FALSE, the default; PSP_APOB §3.3).
#[derive(Debug, Clone, Copy, PartialEq, Eq, FromBytes, IntoBytes, Immutable, KnownLayout)]
#[repr(C)]
pub struct DisableDrtm {
    pub value: u32,
}

impl DisableDrtm {
    pub const fn new() -> Self {
        Self { value: 1 }
    }
}

impl Default for DisableDrtm {
    fn default() -> Self {
        Self::new()
    }
}

impl Command for DisableDrtm {
    const ID: u8 = 0x62;
    const NAME: &'static str = "DisableDrtmCapability";

    fn supported(generation: Variant) -> bool {
        generation == Variant::Gn
    }
}

/// ROM Armor 2/3 Enter SMM Mode (C2P 0x50, `MBOX_BIOS_CMD_ARMOR_ENTER_SMM_MODE`).
/// Sent from SMM with `smm_flag = 1`: locks normal-mode SPI100 writes and
/// returns the flash size in bytes in `flash_size`.
#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, FromBytes, IntoBytes, Immutable, KnownLayout,
)]
#[repr(C)]
pub struct RomArmorEnterSmmMode {
    /// Returned by PSP: SPI flash size in bytes.
    pub flash_size: u32,
    /// `1` for capsule update / recovery mode, `0` for normal lockdown.
    pub capsule_update: u32,
}

impl RomArmorEnterSmmMode {
    pub const fn new(capsule_update: bool) -> Self {
        Self {
            flash_size: 0,
            capsule_update: capsule_update as u32,
        }
    }
}

impl Command for RomArmorEnterSmmMode {
    const ID: u8 = 0x50;
    const NAME: &'static str = "ArmorEnterSmmMode";

    fn supported(generation: Variant) -> bool {
        generation == Variant::Gn
    }
}

/// ROM Armor SPI transaction kind (`C2P 0x51`).
#[repr(u32)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RomArmorOp {
    /// ROM Armor 2 only (ROM Armor 3 reads directly from ROM2/ROM3 MMIO).
    Read = 1,
    Write = 2,
    Erase = 3,
}

/// ROM Armor 2/3 SPI transaction (C2P 0x51, `MBOX_BIOS_CMD_ARMOR_SPI_TRANSACTION`).
/// Sent from SMM with `smm_flag = 1`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, FromBytes, IntoBytes, Immutable, KnownLayout)]
#[repr(C, packed)]
pub struct RomArmorSpiTransaction {
    /// [`RomArmorOp`] discriminant (`1` = read, `2` = write, `3` = erase).
    pub transaction: u32,
    /// Physical address of the SMRAM transfer buffer (must be non-null even for erase).
    pub buffer_ptr: u64,
    /// SPI flash offset in bytes.
    pub offset: u32,
    /// Transfer or erase size in bytes (4 KiB max for write; 4 KiB / 64 KiB aligned for erase).
    pub size: u32,
    /// Non-zero to have PSP read back and validate after write.
    pub read_back: u32,
}

impl RomArmorSpiTransaction {
    pub const fn new(op: RomArmorOp, buffer_ptr: u64, offset: u32, size: u32) -> Self {
        Self {
            transaction: op as u32,
            buffer_ptr,
            offset,
            size,
            read_back: 0,
        }
    }
}

impl Command for RomArmorSpiTransaction {
    const ID: u8 = 0x51;
    const NAME: &'static str = "ArmorSpiTransaction";

    fn supported(generation: Variant) -> bool {
        generation == Variant::Gn
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn smm_info_masks_the_base_and_places_the_flag() {
        let info = SmmInfo::new(0x7700_0000_0abc, 0xffff_fffe_0003, 0x7700_1000, 0x7700_3000);
        assert_eq!(info.smm_base, 0x7700_0000_0000 & 0xff_fffe_0000);
        assert_eq!(info.smm_mask, 0xffff_fffe_0003, "raw, as AGESA");
        assert_eq!(info.smm_flag, 0x7700_3c00);
    }
}
