//! Lenovo ThinkPad X131e SMM: the PCH's own SMI sources only. Coreboot's
//! `x131e` has no `smihandler.c` and routes EC events directly as SCIs.

fstart_platform_intel::smm_default_bin!();
