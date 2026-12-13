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
    /// have it. WH: AmdPspDxeV2Wh's DxeSmmReadyToLock (`0x3670`, MD25
    /// `0x349d` instruction-checked).
    SmmLock = 0x6c,
    "SmmLock",
    |g| matches!(g, Variant::Gn | Variant::Wh)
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
    /// "LockFCHReg". WH: FchSmmInit's SmmReadyToBoot (`0x9550`), same
    /// flag.
    LockFchReg = 0x30,
    "LockFCHReg",
    |g| matches!(g, Variant::Gn | Variant::Wh)
);
header_only!(
    /// The second "LockFCHReg" command of the Milan D2 handler (see
    /// [`LockFchReg`]); its gate flag was not traced.
    LockFchReg3a = 0x3a,
    "LockFCHReg",
    |g| g == Variant::Gn
);
header_only!(
    /// WH's command 3Ah, named "LockGpio" (`psp_c2p.json`): FchSmmInit's
    /// SmmReadyToBoot sends it after [`LockFchReg`] under its own gate,
    /// from SMM with the SMM flag set (Dell `0x9550`). Milan's 3Ah is
    /// [`LockFchReg3a`].
    LockGpio = 0x3a,
    "LockGpio",
    |g| g == Variant::Wh
);
header_only!(
    /// Milan ReadyToBoot when DRTM is off: sent only if a TPM answers at
    /// `0xfed40000` (dword != 0xffffffff) (PSP_APOB §3.3).
    ResetTpmEstablishment = 0x61,
    "ResetTpmEstablishment",
    |g| matches!(g, Variant::Gn | Variant::Wh)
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
        matches!(generation, Variant::Gn | Variant::Wh)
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
        matches!(generation, Variant::Ssp | Variant::Gn | Variant::Wh)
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
        matches!(generation, Variant::Gn | Variant::Wh)
    }
}

/// SignValidateHmacData (34h, AmdPspDxeV2Wh/AmdApcbDxeV4
/// `PspMboxBiosCmdSignValidateHmacDataPreSmm` `0x21DE0`): the PSP signs
/// (`op` 0) or validates (`op` 1) the HMAC of `data_len` bytes at
/// `address`, kept at `hmac_offset` (`hmac_len` 0x100) in the
/// `total`-byte buffer (`ApcbCalcCheckSumExtended`: the APCB, its HMAC
/// after it). The vendor's pre-SMM buffer says size 0x1028; the SMM one
/// (35h) 0x28, as here.
#[derive(Debug, Clone, Copy, PartialEq, Eq, FromBytes, IntoBytes, Immutable, KnownLayout)]
#[repr(C)]
pub struct SignValidateHmac {
    pub address_lo: u32,
    pub address_hi: u32,
    pub total: u32,
    pub reserved: u32,
    pub data_len: u32,
    pub hmac_offset: u32,
    pub hmac_len: u32,
    pub op: u32,
}

impl SignValidateHmac {
    /// Bytes of the HMAC.
    pub const HMAC_LEN: u32 = 0x100;
    pub const SIGN: u32 = 0;
    pub const VALIDATE: u32 = 1;

    /// Sign (or validate) the `len` bytes at `address`, the HMAC after
    /// them.
    pub const fn new(address: u64, len: u32, op: u32) -> Self {
        Self {
            address_lo: address as u32,
            address_hi: (address >> 32) as u32,
            total: len + Self::HMAC_LEN,
            reserved: 0,
            data_len: len,
            hmac_offset: len,
            hmac_len: Self::HMAC_LEN,
            op,
        }
    }
}

impl Command for SignValidateHmac {
    const ID: u8 = 0x34;
    const NAME: &'static str = "SignValidateHmacData";
    fn supported(generation: Variant) -> bool {
        matches!(generation, Variant::Wh)
    }
}

/// SendIvrsAcpiTable (3Fh): where the IVRS is and its length, which the
/// WH PSP takes after the table is built (AmdNbioDxe `0x14720`, buffer
/// size 14h: `{lo, hi, length}`; its caller `0x16c40` sends it when PCDs
/// 223h and 376h are set and installs the table it describes). What the
/// PSP does with it is not known (RUNTIME §1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, FromBytes, IntoBytes, Immutable, KnownLayout)]
#[repr(C)]
pub struct SendIvrsAcpiTable {
    pub address_lo: u32,
    pub address_hi: u32,
    pub length: u32,
}

impl SendIvrsAcpiTable {
    /// The IVRS at `address`, `length` bytes.
    pub const fn new(address: u64, length: u32) -> Self {
        Self {
            address_lo: address as u32,
            address_hi: (address >> 32) as u32,
            length,
        }
    }
}

impl Command for SendIvrsAcpiTable {
    const ID: u8 = 0x3f;
    const NAME: &'static str = "SendIvrsAcpiTable";

    fn supported(generation: Variant) -> bool {
        generation == Variant::Wh
    }
}

/// GetActiveBootPartitionId (36h): the PSP's active boot partition in the
/// buffer's third dword, sent as `FFFF_FFFFh` (SilVenicePei `0xf14810`,
/// GIGABYTE `0x7092da33`; WARM_RESET §2.5). Whether 0/1 are ISH slots A/B
/// is not known.
#[derive(Debug, Clone, Copy, PartialEq, Eq, FromBytes, IntoBytes, Immutable, KnownLayout)]
#[repr(C)]
pub struct GetActiveBootPartitionId {
    pub id: u32,
}

impl GetActiveBootPartitionId {
    pub const fn new() -> Self {
        Self { id: u32::MAX }
    }
}

impl Default for GetActiveBootPartitionId {
    fn default() -> Self {
        Self::new()
    }
}

impl Command for GetActiveBootPartitionId {
    const ID: u8 = 0x36;
    const NAME: &'static str = "GetActiveBootPartitionId";

    fn supported(generation: Variant) -> bool {
        generation == Variant::Wh
    }
}

/// SetBootPartitionId (26h): the partition the PSP boots from after the
/// next (warm) reset; the vendor sends the active one plus 1 after a
/// microcode `ValidateBinary` failure (same witnesses).
#[derive(Debug, Clone, Copy, PartialEq, Eq, FromBytes, IntoBytes, Immutable, KnownLayout)]
#[repr(C)]
pub struct SetBootPartitionId {
    pub id: u32,
}

impl Command for SetBootPartitionId {
    const ID: u8 = 0x26;
    const NAME: &'static str = "SetBootPartitionId";

    fn supported(generation: Variant) -> bool {
        generation == Variant::Wh
    }
}

/// ValidateBinary (38h): the PSP checks the signed binary at `address`,
/// `size` bytes (the vendor's microcode patches, SilVenicePei
/// `0xf14810`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, FromBytes, IntoBytes, Immutable, KnownLayout)]
#[repr(C)]
pub struct ValidateBinary {
    pub address_lo: u32,
    pub address_hi: u32,
    pub size: u32,
}

impl ValidateBinary {
    pub const fn new(address: u64, size: u32) -> Self {
        Self {
            address_lo: address as u32,
            address_hi: (address >> 32) as u32,
            size,
        }
    }
}

impl Command for ValidateBinary {
    const ID: u8 = 0x38;
    const NAME: &'static str = "ValidateBinary";

    fn supported(generation: Variant) -> bool {
        generation == Variant::Wh
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::mem::offset_of;

    #[test]
    fn header_sizes_match_agesa() {
        assert_eq!(C2pBuffer::new(BootDone).header.size, 8);
        assert_eq!(C2pBuffer::new(SmmLock).header.size, 8);
        // The native RV/ZP flows' default buffer.
        assert_eq!(C2pBuffer::new(Default32::<BootDone>::new()).header.size, 32);
        assert_eq!(C2pBuffer::new(SxInfo { sleep_type: 3 }).header.size, 9);
        assert_eq!(C2pBuffer::new(QueryCaps::default()).header.size, 0xc);
        assert_eq!(C2pBuffer::new(DisableDrtm::new()).header.size, 0xc);
        assert_eq!(C2pBuffer::new(BiosDisablePsb::new()).header.size, 0x10);
        // AmdNbioDxe `0x14720`.
        let ivrs = C2pBuffer::new(SendIvrsAcpiTable::new(0x1_2345_6000, 0x3c0));
        assert_eq!(ivrs.header.size, 0x14);
        assert_eq!(
            ivrs.request.as_bytes()[..12],
            [0, 0x60, 0x45, 0x23, 1, 0, 0, 0, 0xc0, 3, 0, 0]
        );
        let smm = C2pBuffer::new(SmmInfo::new(0, 0, 0, 0));
        assert_eq!(smm.header.size, 0x110);
    }

    #[test]
    fn smm_info_layout() {
        // Request-relative offsets of P2CmboxV2Ssp `0x2068`.
        assert_eq!(offset_of!(SmmInfo, trigger), 0x20);
        assert_eq!(offset_of!(SmmInfo, smi_enable), 0x38);
        assert_eq!(offset_of!(SmmInfo, eos), 0x50);
        assert_eq!(offset_of!(SmmInfo, psp_smi_control), 0x68);
        assert_eq!(offset_of!(SmmInfo, c2p_smm_buffer), 0xf8);
        assert_eq!(offset_of!(SmmInfo, smm_flag), 0x100);
        let info = SmmInfo::new(0x7700_0000_0abc, 0xffff_fffe_0003, 0x7700_1000, 0x7700_3000);
        assert_eq!(info.smm_base, 0x7700_0000_0000 & 0xff_fffe_0000);
        assert_eq!(info.smm_mask, 0xffff_fffe_0003, "raw, as AGESA");
        assert_eq!(info.smm_flag, 0x7700_3c00);
        let b = info.as_bytes();
        assert_eq!(
            &b[0x28..0x38],
            &[1, 0, 0, 0, 2, 0, 0, 0, 0xff, 0xff, 0xff, 0xfd, 0, 0, 0, 2]
        );
        assert_eq!(&b[0x78..0x80], &[0xc, 0, 0, 0, 4, 0, 0, 0]);
    }

    #[test]
    fn wh_takes_the_venice_commands_and_3ah_is_its_gpio_lock() {
        for supported in [
            SmmLock::supported,
            LockFchReg::supported,
            ResetTpmEstablishment::supported,
            DisableDrtm::supported,
            LockGpio::supported,
            SendIvrsAcpiTable::supported,
        ] {
            assert!(supported(Variant::Wh));
        }
        assert_eq!((LockGpio::ID, LockFchReg3a::ID), (0x3a, 0x3a));
        assert!(!LockFchReg3a::supported(Variant::Wh));
        assert!(!LockGpio::supported(Variant::Gn));
        assert!(!ClearSmmLock::supported(Variant::Wh));
    }

    #[test]
    fn partition_commands_match_the_vendor_buffers() {
        let get = C2pBuffer::new(GetActiveBootPartitionId::new());
        assert_eq!((get.header.size, get.request.id), (0xc, u32::MAX));
        assert_eq!(
            C2pBuffer::new(SetBootPartitionId { id: 1 }).header.size,
            0xc
        );
        let validate = C2pBuffer::new(ValidateBinary::new(0x1_0000_2000, 0x3800));
        assert_eq!(validate.header.size, 0x14);
        assert_eq!(
            validate.request.as_bytes(),
            [0, 0x20, 0, 0, 1, 0, 0, 0, 0, 0x38, 0, 0]
        );
        for supported in [
            GetActiveBootPartitionId::supported,
            SetBootPartitionId::supported,
            ValidateBinary::supported,
        ] {
            assert!(supported(Variant::Wh) && !supported(Variant::Gn));
        }
    }

    #[test]
    fn psb_magic_at_0xc() {
        let buf = C2pBuffer::new(BiosDisablePsb::new());
        let bytes = buf.request.as_bytes();
        assert_eq!(&bytes[4..8], b"DBSP");
    }
}
