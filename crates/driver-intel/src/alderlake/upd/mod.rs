//! FSP configuration layouts, generated with `fsp2rust`. Do not edit.
//!
//! - `fspm`: `RaptorLakeFspBinPkg/Client/RaptorLakeP` (`IMAGE_REVISION = 0xc01c850`)
//! - `fsps`: `RaptorLakeFspBinPkg/Client/RaptorLakeS` (`IMAGE_REVISION = 0xc00c850`)
//!
//! Both client P and S headers currently share identical UPD layouts and are
//! validated against the selected build's `FSP_REVISION`.

pub mod fspm;
pub mod fsps;
