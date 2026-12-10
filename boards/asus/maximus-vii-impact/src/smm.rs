// SPDX-License-Identifier: MIT OR Apache-2.0
//! Lynx Point APMC/ACPI, TCO and GPE handling; no board SMI sources. The
//! Super I/O's S3 DRAM switch is set by the ramstage on every boot and resume
//! instead ([`crate::superio::setup`]), as in coreboot; ASUS sets it again
//! in its S3-entry SMI.
fstart_platform_intel::smm::smm_bin!(
    handler: fstart_platform_intel::driver_intel_runtime::lynxpoint::smm::handle
);
