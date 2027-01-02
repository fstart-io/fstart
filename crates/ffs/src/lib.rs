//! Firmware Filesystem (FFS): reader, verifier, and image builder.

#![cfg_attr(not(feature = "std"), no_std)]

#[cfg(feature = "alloc")]
extern crate alloc;

pub mod bank;
pub mod capsule;
#[cfg(feature = "directory")]
pub mod directory;
#[cfg(all(feature = "sha2-digest", feature = "directory"))]
pub mod install;
pub mod lz4;
#[cfg(feature = "sha2-digest")]
pub mod mark;
#[cfg(feature = "directory")]
pub mod reader;
pub mod root;
pub mod slot_state;
#[cfg(feature = "sha2-digest")]
pub mod update_table;

#[cfg(feature = "std")]
pub mod builder;

#[cfg(feature = "directory")]
pub use directory::{DirectorySummary, DirectoryView, FileView};
#[cfg(feature = "directory")]
pub use reader::{FfsReader, ReaderError};
