// SPDX-License-Identifier: MIT OR Apache-2.0
//! What a board is to the platform: the SoCs it carries and the facts the
//! flow's services and the host plan read ([`Board`]). Its configuration of
//! each SoC is the argument of that SoC's first phase
//! ([`crate::flow::Identified::enter`]), and its own work runs in its stage
//! `main` between the phases:
//!
//! ```ignore
//! fn main() -> ! {
//!     match fstart_platform_amd::flow::start::<Board>() {
//!         Cpu::Zeppelin(id) => flow(id.enter(CONFIG)),
//!         cpu => cpu.unsupported(),
//!     }
//! }
//! ```

/// The SoCs of the platform, as a board lists the ones it carries.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum SocId {
    Picasso,
    Zeppelin,
    Naples,
    Rome,
    Milan,
    Genoa,
    Siena,
    Turin,
}

impl SocId {
    /// The name of the SoC's firmware tables
    /// (`[package.metadata.fstart.amd.<name>]`) and of its log prefix.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Picasso => "picasso",
            Self::Zeppelin => "zeppelin",
            Self::Naples => "naples",
            Self::Rome => "rome",
            Self::Milan => "milan",
            Self::Genoa => "genoa",
            Self::Siena => "siena",
            Self::Turin => "turin",
        }
    }

    /// The SoC is in the SP3 socket (one flash half per SoC).
    pub const fn sp3(self) -> bool {
        matches!(self, Self::Naples | Self::Rome | Self::Milan)
    }

    /// The SoC is made of the RS I/O die.
    pub const fn rs(self) -> bool {
        matches!(self, Self::Genoa | Self::Siena)
    }

    /// Look up a SoC by its `[package.metadata.fstart.amd.<name>]` table name.
    pub fn from_name(name: &str) -> Option<Self> {
        match name {
            "picasso" => Some(Self::Picasso),
            "zeppelin" => Some(Self::Zeppelin),
            "naples" => Some(Self::Naples),
            "rome" => Some(Self::Rome),
            "milan" => Some(Self::Milan),
            "genoa" => Some(Self::Genoa),
            "siena" => Some(Self::Siena),
            "turin" => Some(Self::Turin),
            _ => None,
        }
    }
}

/// One board-declared APCB v3 token override (`no_std`-safe, read at host plan
/// time).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ApcbTokenOverride {
    pub id: u32,
    pub value: u32,
    pub kind: Option<fstart_amdfw_format::apcb::token::TokenKind>,
}

impl ApcbTokenOverride {
    pub const fn new(
        id: u32,
        value: u32,
        kind: Option<fstart_amdfw_format::apcb::token::TokenKind>,
    ) -> Self {
        Self { id, value, kind }
    }

    /// Disable `PspPsbAutoFuse` (`0x2fcd70c9`) in place where present.
    pub const fn disable_psb_auto_fuse() -> Self {
        Self::new(0x2fcd_70c9, 0, None)
    }

    /// Enable or disable ABL console output (`FchConsoleOutMode`, `0xddb759da`).
    pub const fn abl_console_out(enable: bool) -> Self {
        Self::new(0xddb7_59da, enable as u32, None)
    }
}

/// One board-declared APCB v2 parameter-list override (`no_std`-safe, read at
/// host plan time), keyed by `(group, entry_type, token)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ApcbV2ParamOverride {
    pub group: u16,
    pub entry_type: u16,
    pub token: u16,
    pub value: u64,
}

impl ApcbV2ParamOverride {
    pub const fn new(group: u16, entry_type: u16, token: u16, value: u64) -> Self {
        Self {
            group,
            entry_type,
            token,
            value,
        }
    }
}

/// A board's facts. Host planning and the board's stage read the same
/// values; the flow is the board's `main`.
pub trait Board: 'static {
    /// Shown in the log.
    const NAME: &'static str;
    /// The SoCs the board carries: one image serves all of them.
    const SOCS: &'static [SocId];
    /// A paired SP5 flash ([`crate::sp5`]): where the reset image and the
    /// APOB of each SoC's 16 MiB half are, lower half first, in the order
    /// of [`Self::SOCS`]. Its vendor's PSP and ABL firmware decide them,
    /// so they are the board's, not the SoC's defaults.
    const SP5_HALVES: Option<[crate::sp5::Half; 2]> = None;
    /// Publish CPPC to the OS with the native (FFH) `_CPC` of every thread
    /// (`amd_pstate`), as the vendor's setup option does.
    const NATIVE_CPPC: bool = false;
    /// Logical CPU ceiling over every SoC the board carries (all sockets):
    /// sizes the AP stacks and the SMM image.
    const MAX_CPUS: u16;
    /// A discrete TPM may be fitted (FIFO interface at `0xFED4_0000`, on
    /// LPC or eSPI): probe it, measure the boot (`fstart-tcg`) and describe
    /// it and its event log in ACPI. Off leaves a TPM untouched and hidden.
    const DISCRETE_TPM: bool = false;
    /// BMC sleep-state notification through SMM (ACPI and the handler).
    const BMC_SX_NOTIFY: Option<crate::smm::SleepNotify> = None;
    /// The option sets the board offers, in the order its boot resolves
    /// them after the console level: on SP3 its policy knobs
    /// ([`crate::sp3::board::PolicyOptions`]), then its own sets, each the
    /// `fstart_options::OptionSet` its stage `main` resolves. The build
    /// lists their options (`fbuild options`); nothing else describes
    /// them. A SoC without a settings store lists none.
    const OPTION_SETS: &'static [&'static dyn fstart_options::Describe] = &[];
    /// Machine checks: observed and counted in SMM, then left to the OS,
    /// or the OS's alone ([`crate::smm::ras`]). The board's SMM image
    /// binds the handler with it and its BMC hook.
    const RAS: crate::smm::ras::Policy = crate::smm::ras::Policy::OS_FIRST;
    /// The board's BMC for RAS events: sends one. The boot reports the
    /// last boot's errors with it (beside the BERT); the board's SMM image
    /// binds its handler with the same function.
    const BMC_EVENT: Option<BmcEvent> = None;

    /// The board's ACPI contributions (`\_SB`, `\_SB.PCI0.LPCB`, extra tables),
    /// shared by firmware table emission and the host ACPI baseline check.
    fn acpi_board() -> crate::acpi::Board;

    /// Optional SoC-side `\_SB` AML derived from a board's static silicon
    /// configuration (for example Picasso's FCH UART/I2C/GPIO inventory) for
    /// host ACPI baseline checks.
    fn acpi_soc_sb_aml(_soc: SocId) -> Result<alloc::vec::Vec<u8>, alloc::string::String> {
        Ok(alloc::vec::Vec::new())
    }
    /// Board-owned APCB v3 token overrides for `soc` (applied at host image
    /// assembly time, before any `Cargo.toml` `apcb-tokens` escape hatch).
    fn apcb_tokens(_soc: SocId) -> &'static [ApcbTokenOverride] {
        &[]
    }

    /// Board-owned APCB v2 GPIO RAM-ID triples (`PSP / 0x60`) for `soc`.
    fn apcb_v2_gpio(_soc: SocId) -> Option<[[u8; 3]; 4]> {
        None
    }

    /// Board-owned APCB v2 parameter-list overrides (`(group, entry_type,
    /// token) -> value`) for `soc` (Zeppelin/MJ11, Picasso).
    fn apcb_v2_params(_soc: SocId) -> &'static [ApcbV2ParamOverride] {
        &[]
    }

    /// RO/A/B firmware update policy (ESRT/FMP GUID, capsule PKCS#7 trust
    /// certificates, lowest supported version, and optional test fault
    /// injection). `None` means the board does not support `--option ab=true`.
    const AB_UPDATE: Option<AbUpdateConfig> = None;
}

/// Board-level TPM 2.0 anti-rollback floor policy for AMD RO/A/B stages.
///
/// Maps directly onto `fstart_stage::slot::ro::TpmFloorPolicy` inside `ab::ro`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AbTpmFloorPolicy {
    /// Board has no TPM; use the RO minimum floor only.
    Disabled,
    /// Board has an optional plug-in TPM header.
    ///
    /// Uses the TPM when fitted (provisioning on first enrollment when
    /// `provision` is set). Always halts if a TPM disappears during
    /// `FloorPending` or `Syncing`. On an otherwise settled record that
    /// previously enrolled a TPM, halts only when `halt_on_removal` is true;
    /// otherwise warns and falls back to the RO minimum floor.
    OptionalHeader {
        provision: bool,
        halt_on_removal: bool,
    },
    /// Board always has a TPM (soldered / onboard); fail closed in RO whenever
    /// a discrete FIFO TPM 2.0 does not answer.
    Required { provision: bool },
}

/// Board-level RO/A/B firmware update configuration ([`Board::AB_UPDATE`]).
#[derive(Debug, Clone, Copy)]
pub struct AbUpdateConfig {
    /// Stable physical-board firmware family identifier hashed into signed
    /// `Root.image_family` and RO `TrustBlock.image_family` so `--option ab=true`
    /// builds and `-ab` variants share one update family.
    pub image_family: &'static str,
    /// UEFI ESRT / FMP firmware class GUID.
    pub firmware_guid: [u8; 16],
    /// Minimum firmware version advertised in ESRT (`lowest_supported_version`).
    pub lowest_supported_version: u32,
    /// Trusted X.509 DER certificates for UEFI FMP PKCS#7 capsule authentication.
    pub capsule_trust_certs: &'static [&'static [u8]],
    /// TPM 2.0 anti-rollback floor policy enforced by RO.
    pub tpm_floor: AbTpmFloorPolicy,
    /// Fault-injection hook for automated rollback testing: when true and a
    /// trial boot is active, reset before confirming the trial so RO debits
    /// attempts and falls back to the previous slot.
    pub fail_trial_before_confirm: bool,
}

/// A board's BMC report of a RAS event ([`Board::BMC_EVENT`]).
pub type BmcEvent =
    fn(&crate::smm::ras::Event<'_>, fstart_driver_amd::ccx::tsc::Tsc) -> crate::smm::ras::Delivery;

/// What the flow's services read of the board ([`Board`]).
#[derive(Debug, Clone, Copy)]
pub struct Facts {
    pub name: &'static str,
    pub max_cpus: u16,
    pub discrete_tpm: bool,
    pub native_cppc: bool,
    sp5_half: fn(SocId) -> Option<crate::sp5::Half>,
    pub bmc_sx_notify: Option<crate::smm::SleepNotify>,
    pub ras: crate::smm::ras::Policy,
    pub bmc_event: Option<BmcEvent>,
    pub acpi_board: fn() -> crate::acpi::Board,
    pub ab_update: Option<AbUpdateConfig>,
}

impl Facts {
    pub const fn of<B: Board>() -> Self {
        Self {
            name: B::NAME,
            max_cpus: B::MAX_CPUS,
            discrete_tpm: B::DISCRETE_TPM,
            native_cppc: B::NATIVE_CPPC,
            sp5_half: sp5_half::<B>,
            bmc_sx_notify: B::BMC_SX_NOTIFY,
            ras: B::RAS,
            bmc_event: B::BMC_EVENT,
            acpi_board: B::acpi_board,
            ab_update: B::AB_UPDATE,
        }
    }

    /// Where the board's paired SP5 flash puts `soc`'s reset image and
    /// APOB ([`Board::SP5_HALVES`]), `None` without one.
    pub fn sp5_half(&self, soc: SocId) -> Option<crate::sp5::Half> {
        (self.sp5_half)(soc)
    }
}

/// [`Facts::sp5_half`] of board `B`: a function, so that a board without a
/// paired SP5 flash carries no layouts in its facts.
fn sp5_half<B: Board>(soc: SocId) -> Option<crate::sp5::Half> {
    B::SP5_HALVES?.into_iter().find(|half| half.soc == soc)
}
