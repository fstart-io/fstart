// SPDX-License-Identifier: MIT OR Apache-2.0
//! Alder Lake / Raptor Lake PCH permanent SMI controller.
//!
//! Differs from Sunrise Point in `GPE0_STS`/`GPE0_EN` offsets (`0x60`/`0x70`)
//! and `GEN_PMCON_B.SMI_LOCK` living in `PWRMBASE + 0x1024`.

use super::{ACPI_BASE, AlderLakePch, GenPmconB, PMC_GEN_PMCON_B_OFFSET, PWRM_BASE, PchVariant};
use crate::{
    southbridge::{
        pmio_ich::{PM_CONTROL, PM_STATUS, TcoIo},
        smi::{APM_CNT, APM_CNT_ACPI_DISABLE, APM_CNT_ACPI_ENABLE, busmaster_disable_on_bus},
    },
    sunrise_point::{
        pmio::{Enable, SmiEnable, SmiStatus},
        tco,
    },
};
use fstart_arch::x86::cpu::intel::smm::SmiControl;
use fstart_core::{
    mmio::MmioRegister, pio::PioRegister, pio_register_structs, services::ServiceError,
};
use tock_registers::interfaces::{ReadWriteable, Readable, Writeable};

pio_register_structs! {
    /// Alder Lake / Raptor Lake ACPI PM I/O block (`PMBASE`, 0x100 bytes).
    /// `GPE0_STS` sits at +0x60..+0x70 and `GPE0_EN` at +0x70..+0x80.
    pub(crate) AdlAcpiIo {
        (0x00 => pub status: PioRegister<u16, PM_STATUS::Register>),
        (0x02 => pub enable: PioRegister<u16, Enable::Register>),
        (0x04 => pub control: PioRegister<u32, PM_CONTROL::Register>),
        (0x08 => pub timer: PioRegister<u32>),
        (0x30 => pub smi_enable: PioRegister<u32, SmiEnable::Register>),
        (0x34 => pub smi_status: PioRegister<u32, SmiStatus::Register>),
        (0x60 => pub gpe_status0: PioRegister<u32>),
        (0x64 => pub gpe_status1: PioRegister<u32>),
        (0x68 => pub gpe_status2: PioRegister<u32>),
        (0x6c => pub gpe_status3: PioRegister<u32>),
        (0x70 => pub gpe_enable0: PioRegister<u32>),
        (0x74 => pub gpe_enable1: PioRegister<u32>),
        (0x78 => pub gpe_enable2: PioRegister<u32>),
        (0x7c => pub gpe_enable3: PioRegister<u32>),
    }
}

impl AdlAcpiIo {
    fn gpe_status(&self) -> [PioRegister<u32>; 4] {
        [
            self.gpe_status0(),
            self.gpe_status1(),
            self.gpe_status2(),
            self.gpe_status3(),
        ]
    }

    fn gpe_enable(&self) -> [PioRegister<u32>; 4] {
        [
            self.gpe_enable0(),
            self.gpe_enable1(),
            self.gpe_enable2(),
            self.gpe_enable3(),
        ]
    }
}

pub type Config = ();
pub type EnableState = ();

pub struct Controller {
    pm: AdlAcpiIo,
    tco: TcoIo,
    pmcon_b: MmioRegister<u32, GenPmconB::Register>,
}

impl Controller {
    /// # Safety
    /// Caller owns decoded `ACPI_BASE`, `tco::BASE`, and `PWRM_BASE` with no
    /// concurrent SMI or OS access.
    pub unsafe fn bind() -> Result<Self, ServiceError> {
        // SAFETY: caller's contract.
        let controller = unsafe { Self::new_unchecked() };
        if controller.pmcon_b.is_set(GenPmconB::SMI_LOCK) {
            return Err(ServiceError::HardwareError);
        }
        Ok(controller)
    }

    /// # Safety
    /// `ACPI_BASE`, `tco::BASE`, and `PWRM_BASE` must be live and decoded.
    unsafe fn new_unchecked() -> Self {
        Self {
            pm: AdlAcpiIo::new(ACPI_BASE),
            tco: TcoIo::new(tco::BASE),
            // SAFETY: caller's contract; `GEN_PMCON_B` sits at `PWRMBASE + 0x1024`.
            pmcon_b: unsafe { MmioRegister::new(PWRM_BASE + PMC_GEN_PMCON_B_OFFSET) },
        }
    }

    fn clear_status(&self, clear_wake_status: bool) {
        self.pm.smi_status().set(self.pm.smi_status().get());
        self.tco.reset_tco_status();
        if clear_wake_status {
            self.pm.status().set(self.pm.status().get());
            for status in self.pm.gpe_status() {
                status.set(status.get());
            }
        }
    }

    fn handle_sleep(&self, sleep_type: Option<PM_CONTROL::SLEEP_TYPE::Value>) {
        self.pm.smi_enable().modify(SmiEnable::SLEEP::CLEAR);
        // Only S5 is advertised in DSDT; reject S3 and unknown sleep types
        // since we do not flush caches or support resume yet.
        if sleep_type != Some(PM_CONTROL::SLEEP_TYPE::Value::S5) {
            self.pm.control().modify(PM_CONTROL::SLEEP_ENABLE::CLEAR);
            self.pm.smi_enable().modify(SmiEnable::SLEEP::SET);
            return;
        }
        for status in self.pm.gpe_status() {
            status.set(status.get());
        }
        for enable in self.pm.gpe_enable() {
            enable.set(0);
        }
        // SAFETY: SMM handler owns PCI configuration space.
        unsafe { busmaster_disable_on_bus(0) };
        self.pm.status().set(self.pm.status().get());
        self.pm
            .control()
            .modify(PM_CONTROL::SLEEP_TYPE::S5 + PM_CONTROL::SLEEP_ENABLE::SET);
        fstart_arch::x86::boot::halt()
    }

    fn handle(&self) {
        let status = self.pm.smi_status().extract();
        let acpi = self.pm.control().is_set(PM_CONTROL::SCI_EN);
        self.pm.smi_status().set(status.get());
        if status.is_set(SmiStatus::SLEEP) {
            // Do not check PM1_CNT.SLP_EN: it is write-only on Intel PCH and
            // does not read back as 1 when SLP_SMI_EN intercepts the write.
            let sleep_type = self.pm.control().read_as_enum(PM_CONTROL::SLEEP_TYPE);
            self.handle_sleep(sleep_type);
        }
        if status.is_set(SmiStatus::APM) {
            let cmd = PioRegister::<u8>::new(APM_CNT).get();
            match cmd {
                APM_CNT_ACPI_ENABLE => self.set_acpi_mode(true),
                APM_CNT_ACPI_DISABLE => self.set_acpi_mode(false),
                _ => {}
            }
        }
        if !acpi && status.is_set(SmiStatus::PM1) {
            let pm1 = self.pm.status().extract();
            let pwrbtn_en = self.pm.enable().is_set(Enable::POWER_BUTTON);
            self.pm.status().set(pm1.get());
            if pwrbtn_en && pm1.is_set(PM_STATUS::POWER_BUTTON) {
                self.handle_sleep(Some(PM_CONTROL::SLEEP_TYPE::Value::S5));
            }
        }
        if !acpi && status.is_set(SmiStatus::GPE0) {
            for gpe in self.pm.gpe_status() {
                gpe.set(gpe.get());
            }
        }
        if status.is_set(SmiStatus::TCO) {
            // Clear TCO status only: FSP-S leaves ShowSpiController=0 and
            // PchLockDownBiosLock=0 on ADL/RPL client defaults, so calling
            // `spi::service_write_protection()` here would halt on 0xffff_ffff.
            self.tco.reset_tco_status();
        }
        self.pm.smi_enable().modify(SmiEnable::EOS::SET);
    }

    pub(crate) fn set_acpi_mode(&self, enabled: bool) {
        self.pm.control().modify(if enabled {
            PM_CONTROL::SCI_EN::SET
        } else {
            PM_CONTROL::SCI_EN::CLEAR
        });
    }

    pub(crate) fn quiesce_for_relocation(&self, clear_wake_status: bool) {
        self.pm.smi_enable().set(0);
        self.pm.enable().set(0);
        for enable in self.pm.gpe_enable() {
            enable.set(0);
        }
        self.clear_status(clear_wake_status);
    }

    pub(crate) fn enable_permanent_smi(&self, clear_wake_status: bool) {
        // Never restore stale OS-leftover PM1/GPE0 enables (e.g. RTC_EN in the
        // RTC well) while SCI_EN=0; enable only PWRBTN + GBL on PM1, and clear
        // all GPE0 enables.
        self.pm
            .enable()
            .write(Enable::POWER_BUTTON::SET + Enable::GLOBAL::SET);
        for enable in self.pm.gpe_enable() {
            enable.set(0);
        }
        self.clear_status(clear_wake_status);
        self.pm.smi_enable().write(
            SmiEnable::GLOBAL::SET
                + SmiEnable::EOS::SET
                + SmiEnable::SLEEP::SET
                + SmiEnable::APM::SET,
        );
    }

    pub(crate) fn lock_permanent_smi(&self) -> bool {
        self.pmcon_b.modify(GenPmconB::SMI_LOCK::SET);
        self.pmcon_b.is_set(GenPmconB::SMI_LOCK) && self.pm.smi_enable().is_set(SmiEnable::GLOBAL)
    }
}

/// Entry point for the separately linked SMM binary.
#[inline(always)]
pub fn handle(_context: &mut fstart_smm::SmmContext<'_>, _config: &Config) {
    // SAFETY: installer bound the controller inside locked SMRAM.
    unsafe { Controller::new_unchecked() }.handle();
}

impl<V: PchVariant> SmiControl for AlderLakePch<V> {
    type EnableState = EnableState;
    type HandlerConfig = Config;

    fn smm_handler_config(&self) -> Config {}

    fn set_acpi_mode(&self, enabled: bool) {
        self.smi_controller().set_acpi_mode(enabled);
    }

    fn quiesce_for_relocation(&self, clear_wake_status: bool) -> EnableState {
        self.smi_controller()
            .quiesce_for_relocation(clear_wake_status);
    }

    fn enable_permanent_smi(&self, _previous: EnableState, clear_wake_status: bool) {
        self.smi_controller()
            .enable_permanent_smi(clear_wake_status);
    }

    fn lock_permanent_smi(&self) -> bool {
        self.smi_controller().lock_permanent_smi()
    }
}
