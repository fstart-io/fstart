//! Common SMM image ABI and SMRAM layout helpers.

#![cfg_attr(not(feature = "std"), no_std)]

pub mod comm;
pub mod handler;
pub mod header;
pub mod installer;
pub mod layout;
pub mod runtime;
pub mod save_state;
#[cfg(feature = "stage-bin")]
pub mod stage;

pub use comm::{
    CommError, MemoryRange, SMM_IDENTITY_MAP_END, SmmBufferPolicy, validate_outside_smram,
};
pub use handler::*;
pub use header::{CorebootOffsets, EntryDescriptor, HeaderError, SmmImageHeader};
pub use installer::{
    DefaultRelocationCallbackConfig, InstallConfig, InstallError, InstalledSmmImage,
    install_default_relocation_callback_stub, install_pic_image,
};
pub use layout::{
    CpuSmmLayout, LayoutError, SMM_IDENTITY_TABLE_SIZE, SmramLayout, X86_SAVE_STATE_SIZE,
    build_identity_tables, build_relocation_identity_tables, compute_common_base,
    compute_cpu_layout, compute_page_table_base,
};
pub use runtime::{
    CorebootModuleArgs, HANDLER_CONFIG_ALIGNMENT, HANDLER_CONFIG_CAPACITY, SmmEntryParams,
    SmmRuntime,
};
pub use save_state::{SaveStateError, X86SaveState, X86SaveStateFormat};
#[cfg(feature = "stage-bin")]
pub use stage::handle;
