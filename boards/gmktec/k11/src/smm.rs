// SPDX-License-Identifier: MIT OR Apache-2.0
//! The FCH ACPI-mode, sleep, power-button, and PSP P2C SMI handling; the K11
//! has no board-specific SMI sources of its own.

fstart_platform_amd::smm::smm_bin!(handler: fstart_platform_amd::phoenix::smm::handle);
