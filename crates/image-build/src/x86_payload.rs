//! The payloads of the x86 platforms (`--payload`): one name, stage feature
//! and FFS entry each, whatever the silicon. What a board cannot hold or run
//! is its platform's to refuse.

use crate::plan::{BuildSelection, PlanError, X86LinuxOptions};
use fstart_core::payload_manifest::{
    X86_LINUX_DEFAULT_KERNEL_LOAD_ADDR, X86_LINUX_DEFAULT_ZERO_PAGE_ADDR,
};
use fstart_core::{Compression, PayloadConfig};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum X86Payload {
    Halt,
    /// A bzImage (`--kernel`), stored in the FFS.
    Linux,
    /// A coreboot payload such as SeaBIOS (`--kernel`), stored in the FFS.
    Coreboot,
    /// crabios, a legacy PC BIOS, linked into the stage.
    Crabios,
    /// CrabEFI linked into the stage.
    Uefi,
    /// CrabEFI's graphical boot manager.
    UefiUi,
    /// CrabEFI without its optional drivers.
    UefiBasic,
}

impl X86Payload {
    /// The selected payload (default halt), one of the `supported` ones of
    /// `platform`.
    pub fn select(
        selection: &BuildSelection,
        linux: &X86LinuxOptions,
        platform: &str,
        supported: &[Self],
    ) -> Result<Self, PlanError> {
        let name = selection.payload.as_deref().unwrap_or(Self::Halt.name());
        let payload = (supported.iter().copied())
            .find(|payload| payload.name() == name)
            .ok_or_else(|| {
                let names: Vec<_> = supported.iter().map(|payload| payload.name()).collect();
                PlanError::unsupported_payload(format!(
                    "{platform} payloads are {}, not {name}",
                    names.join(", ")
                ))
            })?;
        if linux.any() && payload != Self::Linux {
            return Err("x86 Linux options require '--payload linux'".into());
        }
        Ok(payload)
    }

    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Halt => "halt",
            Self::Linux => "linux",
            Self::Coreboot => "coreboot",
            Self::Crabios => "crabios",
            Self::Uefi => "uefi",
            Self::UefiUi => "uefi-ui",
            Self::UefiBasic => "uefi-basic",
        }
    }

    #[must_use]
    pub const fn is_uefi(self) -> bool {
        matches!(self, Self::Uefi | Self::UefiUi | Self::UefiBasic)
    }

    /// The platform feature the payload's stage needs.
    #[must_use]
    pub const fn feature(self) -> Option<&'static str> {
        match self {
            Self::Halt => None,
            Self::Linux => Some("payload-linux"),
            Self::Coreboot => Some("payload-coreboot"),
            Self::Crabios => Some("payload-crabios"),
            Self::Uefi => Some("payload-uefi"),
            Self::UefiUi => Some("payload-uefi-ui"),
            Self::UefiBasic => Some("payload-uefi-basic"),
        }
    }

    /// The payload's entry in the FFS; none if the stage is all there is.
    /// Linux gets no command line unless the build has one: there is no
    /// implicit serial console.
    pub fn config(
        self,
        linux: &X86LinuxOptions,
        compression: Compression,
    ) -> Result<Option<PayloadConfig>, String> {
        Ok(match self {
            Self::Halt | Self::Crabios => None,
            Self::Uefi | Self::UefiUi | Self::UefiBasic => {
                Some(fstart_core::x86_uefi_payload(compression))
            }
            Self::Coreboot => Some(fstart_core::x86_coreboot_payload(compression)),
            Self::Linux => Some(fstart_core::x86_linux_payload(
                (linux.kernel_load_addr).unwrap_or(X86_LINUX_DEFAULT_KERNEL_LOAD_ADDR),
                X86_LINUX_DEFAULT_ZERO_PAGE_ADDR,
                linux.bootargs.as_deref().unwrap_or_default(),
                linux.print_mtrrs,
                compression,
            )?),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn select(name: Option<&str>, linux: &X86LinuxOptions) -> Result<X86Payload, PlanError> {
        let selection = BuildSelection {
            payload: name.map(Into::into),
            ..Default::default()
        };
        let supported = [X86Payload::Halt, X86Payload::Linux, X86Payload::Crabios];
        X86Payload::select(&selection, linux, "test", &supported)
    }

    #[test]
    fn a_platform_takes_only_the_payloads_it_names() {
        let none = X86LinuxOptions::default();
        assert_eq!(select(None, &none).unwrap(), X86Payload::Halt);
        assert_eq!(select(Some("crabios"), &none).unwrap(), X86Payload::Crabios);
        // `bundle` skips a board that does not take a payload.
        for name in ["uefi", "typo"] {
            assert!(
                select(Some(name), &none)
                    .unwrap_err()
                    .is_unsupported_payload()
            );
        }
        let linux = X86LinuxOptions {
            print_mtrrs: true,
            ..Default::default()
        };
        assert_eq!(select(Some("linux"), &linux).unwrap(), X86Payload::Linux);
        let error = select(Some("crabios"), &linux).unwrap_err();
        assert!(!error.is_unsupported_payload());
    }

    #[test]
    fn a_payload_linked_into_the_stage_has_no_file() {
        let config = |payload: X86Payload| {
            (payload.config(&X86LinuxOptions::default(), Compression::None)).unwrap()
        };
        assert_eq!(X86Payload::Crabios.feature(), Some("payload-crabios"));
        assert!(config(X86Payload::Crabios).is_none());
        assert!(config(X86Payload::Coreboot).is_some());
    }
}
