// SPDX-License-Identifier: MIT OR Apache-2.0
//! The SoC's SMI handler; the board has no sources of its own.

fstart_platform_amd::smm::smm_bin!(handler: fstart_platform_amd::am4::smm::handle);
