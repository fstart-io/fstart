//! The S8030's facts ([`fstart_platform_amd::board::Board`]) and what its
//! stage `main` passes to the phases and does between them:
//! the AST2500 console path, the GPIO program, the DXIO lane map with the
//! detected M.2 modes and the BMC's Gen3 cap, and the silicon policy.

use fstart_core::services::{Timer, TimerDelay};
use fstart_driver_amd::dxio::lanes::Engine;
use fstart_driver_amd::dxio::wire::MAX_ENGINES;
use fstart_driver_amd::fch::FchHw;
use fstart_driver_amd::fch::gpio::Pad;
use fstart_driver_uart::ns16550::Ns16550Config;
use fstart_platform_amd::board::SocId;
use fstart_platform_amd::smm::{SleepNotify, ras};
use fstart_platform_amd::sp3::board::{self, BoardError, Gpio, Policy};

use crate::dxio::{Detected, M2Mode, Options};
use fstart_platform_amd::sp3::silicon::Generation;

use crate::{Board, bmc, dxio, gpio, policy};

/// The M.2 detect pads in each generation's OEM form (CN1, CN3).
static DETECT_ROME: [Pad; 2] = gpio::m2_detect_pads(Generation::Rome);
static DETECT_MILAN: [Pad; 2] = gpio::m2_detect_pads(Generation::Milan);

/// ESRT firmware class GUID for Tyan S8030 (`e7a4b830-8030-4f53-91a2-f57a27580300`).
pub const FIRMWARE_GUID: [u8; 16] = [
    0x30, 0xb8, 0xa4, 0xe7, 0x30, 0x80, 0x53, 0x4f, 0x91, 0xa2, 0xf5, 0x7a, 0x27, 0x58, 0x03, 0x00,
];

#[cfg(feature = "dev-keys")]
const DEV_CAPSULE_TRUST_CERT_DER: &[u8] = include_bytes!("../dev-capsule-cert.der");

#[cfg(feature = "dev-keys")]
static CAPSULE_TRUST_CERTS: &[&[u8]] = &[DEV_CAPSULE_TRUST_CERT_DER];

#[cfg(not(feature = "dev-keys"))]
static CAPSULE_TRUST_CERTS: &[&[u8]] = &[];

/// Rome and Milan; the PSP boots the image's Rome (lower) or Milan
/// (upper) half and both carry this build.
impl fstart_platform_amd::board::Board for Board {
    const NAME: &'static str = "Tyan S8030";
    const SOCS: &'static [SocId] = &[SocId::Rome, SocId::Milan];
    /// 1P, 64 cores with SMT (Rome and Milan alike).
    const MAX_CPUS: u16 = 128;
    /// J40 takes an LPC TPM module (Tyan lists TM-TPM2-I-3353, SLB9665).
    /// Unlike the vendor's Setup default it is used when fitted: without a
    /// module the probe finds nothing.
    const DISCRETE_TPM: bool = true;
    /// The vendor DSDT's `BSMI` = 0xC0 and BmcAcpi's SW SMIs 0xC0–0xC5.
    const BMC_SX_NOTIFY: Option<SleepNotify> = Some(SleepNotify {
        kcs_port: bmc::KCS_PORT,
        kcs_spacing: bmc::KCS_SPACING as u8,
        sw_smi_base: 0xC0,
    });
    const OPTION_SETS: &'static [&'static dyn fstart_options::Describe] =
        &[&POLICY_OPTIONS, &dxio::SETUP];
    /// Corrected errors counted in SMM and reported to the BMC's SEL
    /// ([`crate::bmc::sel`]), ten per thresholding SMI. Not PFEH any more:
    /// its intercepted status writes cannot be replayed under Linux 7.3
    /// (`fstart_driver_amd::ccx::ras`).
    const RAS: ras::Policy = ras::Policy::THRESHOLDS;
    const BMC_EVENT: Option<fstart_platform_amd::board::BmcEvent> = Some(bmc::sel);

    fn acpi_board() -> fstart_platform_amd::acpi::Board {
        bmc::acpi_board()
    }
    fn apcb_tokens(_soc: SocId) -> &'static [fstart_platform_amd::board::ApcbTokenOverride] {
        const TOKENS: &[fstart_platform_amd::board::ApcbTokenOverride] =
            &[fstart_platform_amd::board::ApcbTokenOverride::disable_psb_auto_fuse()];
        TOKENS
    }

    const AB_UPDATE: Option<fstart_platform_amd::board::AbUpdateConfig> =
        Some(fstart_platform_amd::board::AbUpdateConfig {
            image_family: "tyan-s8030",
            firmware_guid: FIRMWARE_GUID,
            lowest_supported_version: 1,
            capsule_trust_certs: CAPSULE_TRUST_CERTS,
            // J40 is a removable LPC TPM header: use the TPM when fitted, warn
            // and fall back to the RO minimum if unplugged while settled, and
            // still halt if removed mid-transition (`FloorPending`/`Syncing`).
            // Deployments with a mandatory TPM can flip this to `Required`.
            tpm_floor: fstart_platform_amd::board::AbTpmFloorPolicy::OptionalHeader {
                provision: true,
                halt_on_removal: false,
            },
            fail_trial_before_confirm: cfg!(all(feature = "fail-trial", feature = "dev-keys")),
        });
}

/// The policy knobs over Rome's policy; Milan's board values are the same.
static POLICY_OPTIONS: board::PolicyOptions = board::PolicyOptions {
    config,
    generation: Generation::Rome,
};

/// The policy knobs the user may override: "Restore AC Power Loss", as the
/// vendor Setup offers it.
pub static OPTIONS: [fstart_options::Knob<Policy>; 1] = [board::knob::POWER_FAIL];

/// The board's configuration of its SoC for `generation`.
pub fn config(generation: Generation) -> fstart_platform_amd::sp3::board::Config {
    fstart_platform_amd::sp3::board::Config {
        policy: policy(generation),
        options: &OPTIONS,
    }
}

/// The board's console: the AST2500's Super I/O UART.
pub const CONSOLE: Ns16550Config = bmc::CONSOLE;

/// The silicon policy for `generation`.
pub fn policy(generation: Generation) -> Policy {
    Policy {
        df: policy::df(),
        nbio: policy::nbio(),
        power: policy::power(),
        ccx: policy::ccx(),
        fch_env: policy::fch_env(generation),
        sata: [
            fstart_driver_amd::fch::huashan::sata::SataPolicy::socket0(),
            fstart_driver_amd::fch::huashan::sata::SataPolicy::socket1(),
        ],
        dxio: policy::dxio(generation),
    }
}

/// The M.2 detect pads (CN1, CN3) in the generation's OEM form.
pub fn detect_pads(generation: Generation) -> &'static [Pad] {
    match generation {
        Generation::Milan => &DETECT_MILAN,
        Generation::Rome | Generation::Naples => &DETECT_ROME,
    }
}

/// The GPIO program after the detect pads.
pub fn gpio(generation: Generation) -> Gpio {
    Gpio {
        early: gpio::rome_oem_pads(generation),
        table: &gpio::CPM_GPIO,
    }
}

/// The table identity: board identity only. Type 38 is the KCS of
/// [`bmc::acpi_board`].
pub fn smbios_identity() -> fstart_acpi::smbios::SmbiosIdentity<'static> {
    fstart_acpi::smbios::SmbiosIdentity::new("TYAN", "S8030")
}

/// Before the console: open the LPC decodes and set up the AST2500's
/// Super I/O for the console UART.
pub fn early_init<H: FchHw>(fch: &H) -> Result<(), BoardError> {
    bmc::open_lpc_decodes(fch);
    bmc::early_init().map(drop).map_err(|_| BoardError::Device)
}

/// What the DXIO lane map depends on at runtime: the M.2 modes from the
/// detect pad `levels` and the BMC's Gen3 cap. Needs the KCS window
/// [`early_init`] opened.
pub fn detect(levels: &[bool], timer: &dyn Timer) -> Detected {
    let level = |i: usize| levels.get(i).copied().unwrap_or(true);
    // SAFETY: `early_init` opened the KCS window; the flow owns it.
    let mut kcs = unsafe { bmc::kcs(TimerDelay(timer)) };
    Detected {
        m2: [M2Mode::from_detect(level(0)), M2Mode::from_detect(level(1))],
        m2_gen3: bmc::m2_gen3_cap(&mut kcs),
    }
}

/// The DXIO lane map with the slot `options`.
pub fn dxio_engines(
    generation: Generation,
    options: &Options,
    detected: &Detected,
) -> heapless::Vec<Engine<'static>, MAX_ENGINES> {
    dxio::engines(generation, options, detected)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_offered_knob_has_its_own_key() {
        let metas = fstart_log::option::KNOBS
            .iter()
            .map(|k| &k.meta)
            .chain(OPTIONS.iter().map(|k| &k.meta))
            .chain(dxio::KNOBS.iter().map(|k| &k.meta));
        assert_eq!(fstart_options::duplicate_key(metas), None);
    }
}
