//! Firmware settings via CrabEFI's CFR menu and variable store or CMOS.

use alloc::vec::Vec;

use fstart_core::services::{FlashRegion, ServiceError};
use fstart_options::Source;
use fstart_options::cmos::{Cmos, Ram};

pub struct FirmwareSettings {
    pub cfr: Vec<u8>,
    pub cmos: Option<Cmos<&'static (dyn Ram + Sync)>>,
}

pub struct FlashStorage<F: FlashRegion + Send> {
    region: F,
    size: u32,
    erase_size: u32,
    writable: bool,
}

impl<F: FlashRegion + Send> FlashStorage<F> {
    pub fn new(region: F, size: u32, erase_size: u32, writable: bool) -> Self {
        Self {
            region,
            size,
            erase_size,
            writable,
        }
    }
}

fn storage_error(error: ServiceError) -> crabefi::StorageError {
    match error {
        ServiceError::InvalidParam => crabefi::StorageError::InvalidArgument,
        ServiceError::NotSupported => crabefi::StorageError::WriteProtected,
        ServiceError::Timeout => crabefi::StorageError::Timeout,
        ServiceError::NotInitialized => crabefi::StorageError::NotInitialized,
        _ => crabefi::StorageError::IoError,
    }
}

impl<F: FlashRegion + Send> crabefi::StorageBackend for FlashStorage<F> {
    fn name(&self) -> &str {
        "fstart flash region"
    }
    fn size(&self) -> u32 {
        self.size
    }
    fn program_granularity(&self) -> u32 {
        1
    }
    fn erase_granularity(&self) -> u32 {
        self.erase_size
    }
    fn is_write_protected(&self) -> bool {
        !self.writable
    }
    fn read(&mut self, offset: u32, buffer: &mut [u8]) -> Result<(), crabefi::StorageError> {
        self.region.read(offset, buffer).map_err(storage_error)
    }
    fn program(&mut self, offset: u32, data: &[u8]) -> Result<(), crabefi::StorageError> {
        self.region.program(offset, data).map_err(storage_error)
    }
    fn erase(&mut self, offset: u32, size: u32) -> Result<(), crabefi::StorageError> {
        self.region.erase(offset, size).map_err(storage_error)
    }
}

pub(crate) struct SettingsHooks;

impl crabefi::PlatformHooks for SettingsHooks {
    fn firmware_settings_available(&self) -> bool {
        crabefi::cfr::get_cfr().is_some()
    }

    fn show_firmware_settings(&self) -> bool {
        if crabefi::cfr::get_cfr().is_none() {
            return false;
        }
        crabefi::cfr_menu::show_cfr_menu();
        true
    }
}

struct CmosStore(Cmos<&'static (dyn Ram + Sync)>);

impl crabefi::cfr::OptionStore for CmosStore {
    fn keeps(&self, _option: &crabefi::cfr::CfrOption) -> bool {
        true
    }

    fn read(&self, option: &crabefi::cfr::CfrOption) -> Option<crabefi::cfr::CfrValue> {
        use crabefi::cfr::{CfrOptionType, CfrValue};
        let value = self.0.read(&option.opt_name).ok()??;
        Some(match option.option_type {
            CfrOptionType::Bool { .. } => CfrValue::Bool(value != 0),
            _ => CfrValue::Number(value),
        })
    }

    fn write(
        &self,
        option: &crabefi::cfr::CfrOption,
        value: &crabefi::cfr::CfrValue,
    ) -> Result<(), &'static str> {
        use crabefi::cfr::{CfrOptionType, CfrValue};
        let value = match *value {
            CfrValue::Bool(b) => u32::from(b),
            CfrValue::Number(n) => n,
            CfrValue::Varchar(_) => return Err("CMOS keeps numbers only"),
        };
        // The form's default is the board's value: CMOS only has room for
        // what differs from it.
        let board = match option.option_type {
            CfrOptionType::Bool { default } => Some(u32::from(default)),
            CfrOptionType::Number { default, .. } | CfrOptionType::Enum { default, .. } => {
                Some(default)
            }
            _ => None,
        };
        let stored = if board == Some(value) {
            self.0.remove(&option.opt_name)
        } else {
            self.0.write(&option.opt_name, value)
        };
        stored.map_err(|error| match error {
            fstart_options::cmos::WriteError::Full => "CMOS option space full",
            fstart_options::cmos::WriteError::Readback => "CMOS write failed",
        })
    }
}

pub(crate) fn install(settings: &mut FirmwareSettings) -> bool {
    let Some(cfr) = crabefi::cfr::parse_cfr(&settings.cfr) else {
        return false;
    };
    crabefi::cfr::store_cfr(cfr);
    if let Some(cmos) = settings.cmos.take() {
        crabefi::cfr::set_option_store(alloc::boxed::Box::leak(alloc::boxed::Box::new(CmosStore(
            cmos,
        ))));
    }
    true
}
