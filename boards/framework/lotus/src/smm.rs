// SPDX-License-Identifier: MIT OR Apache-2.0
//! The FCH ACPI-mode, sleep and power-button SMI handling; the lotus has no
//! SMI sources of its own. The flow halts before it installs SMM.

fstart_platform_amd::smm::smm_bin!(handler: fstart_platform_amd::smm::handle);
