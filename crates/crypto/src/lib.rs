#![no_std]

pub mod digest;
#[cfg(feature = "pcr-banks")]
pub mod pcr;
pub mod verify;

pub use digest::{DigestError, hash_digest_set};
pub use verify::{VerifyError, verify_signature};

#[cfg(feature = "sha2-digest")]
pub use digest::hash_sha256;

#[cfg(feature = "sha3-digest")]
pub use digest::hash_sha3_256;
