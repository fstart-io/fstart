// SPDX-License-Identifier: MIT OR Apache-2.0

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
    Phoenix,
    Matisse,
    Vermeer,
}

impl SocId {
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
            Self::Phoenix => "phoenix",
            Self::Matisse => "matisse",
            Self::Vermeer => "vermeer",
        }
    }

    pub const fn sp3(self) -> bool {
        matches!(self, Self::Naples | Self::Rome | Self::Milan)
    }

    pub const fn am4(self) -> bool {
        matches!(self, Self::Matisse | Self::Vermeer)
    }

    pub const fn rs(self) -> bool {
        matches!(self, Self::Genoa | Self::Siena)
    }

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
            "phoenix" => Some(Self::Phoenix),
            "matisse" => Some(Self::Matisse),
            "vermeer" => Some(Self::Vermeer),
            _ => None,
        }
    }
}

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

pub trait Board: 'static {
    const NAME: &'static str;
    const SOCS: &'static [SocId];
    /// Where the reset image and the APOB of an SP5 SoC are, if the board's
    /// APCBs put them elsewhere than the SoC's layout.
    const PLACEMENTS: &'static [crate::sp5::Placement] = &[];

    const PHOENIX: Option<&'static crate::phoenix::Config> = None;
    const NATIVE_CPPC: bool = false;
    /// Logical CPU ceiling across all sockets and supported SoCs.
    const MAX_CPUS: u16;
    /// Probe and measure with a discrete FIFO TPM at `0xFED4_0000` (LPC/eSPI).
    const DISCRETE_TPM: bool = false;
    const BMC_SX_NOTIFY: Option<crate::smm::SleepNotify> = None;
    const OPTION_SETS: &'static [&'static dyn fstart_options::Describe] = &[];
    const RAS: crate::smm::ras::Policy = crate::smm::ras::Policy::OS_FIRST;
    const BMC_EVENT: Option<BmcEvent> = None;

    fn acpi_board() -> crate::acpi::Board;

    fn acpi_soc_sb_aml(_soc: SocId) -> Result<alloc::vec::Vec<u8>, alloc::string::String> {
        Ok(alloc::vec::Vec::new())
    }

    fn acpi_bridges(_soc: SocId) -> Option<alloc::vec::Vec<crate::acpi::prt::Bridge>> {
        None
    }

    fn apcb_tokens(_soc: SocId) -> &'static [ApcbTokenOverride] {
        &[]
    }

    /// APCB v2 GPIO RAM-ID triples (`PSP / 0x60`).
    fn apcb_v2_gpio(_soc: SocId) -> Option<[[u8; 3]; 4]> {
        None
    }

    fn apcb_v2_params(_soc: SocId) -> &'static [ApcbV2ParamOverride] {
        &[]
    }
}

pub mod i2c;

pub type BmcEvent =
    fn(&crate::smm::ras::Event<'_>, fstart_driver_amd::ccx::tsc::Tsc) -> crate::smm::ras::Delivery;

#[derive(Debug, Clone, Copy)]
pub struct Facts {
    pub name: &'static str,
    pub max_cpus: u16,
    pub discrete_tpm: bool,
    pub native_cppc: bool,
    placements: &'static [crate::sp5::Placement],
    /// The flash of a server board: a 16 MiB half per SoC.
    pub flash_size: u32,
    pub bmc_sx_notify: Option<crate::smm::SleepNotify>,
    pub ras: crate::smm::ras::Policy,
    pub bmc_event: Option<BmcEvent>,
    pub acpi_board: fn() -> crate::acpi::Board,
}

impl Facts {
    pub const fn of<B: Board>() -> Self {
        Self {
            name: B::NAME,
            max_cpus: B::MAX_CPUS,
            discrete_tpm: B::DISCRETE_TPM,
            native_cppc: B::NATIVE_CPPC,
            placements: B::PLACEMENTS,
            flash_size: (B::SOCS.len() * fstart_amdfw_format::HALF_SIZE) as u32,
            bmc_sx_notify: B::BMC_SX_NOTIFY,
            ras: B::RAS,
            bmc_event: B::BMC_EVENT,
            acpi_board: B::acpi_board,
        }
    }

    pub fn placement(&self, soc: SocId) -> Option<&'static crate::sp5::Placement> {
        self.placements
            .iter()
            .find(|placement| placement.soc == soc)
    }
}
