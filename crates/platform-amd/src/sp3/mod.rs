pub mod acpi;
pub mod board;

pub mod einj;
pub mod entry;
#[cfg(all(feature = "bundle", target_os = "none"))]
pub(crate) mod flow;
pub mod layout;
pub mod silicon;
pub mod smbios;
pub mod smm;

#[cfg(all(feature = "bundle", target_os = "none"))]
pub mod soc;
#[cfg(all(feature = "bundle", target_os = "none"))]
pub use soc::{Engines, Socket};
