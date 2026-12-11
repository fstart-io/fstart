//! Tiger Lake and Alder Lake capabilities are available for configuration
//! validation. There is no display executor for this generation yet.

use crate::gma::generation::{GenerationOps, sealed};
use crate::gma::types::Generation;

/// Tiger Lake generation marker.
pub struct Tigerlake;

impl sealed::Sealed for Tigerlake {}

impl GenerationOps for Tigerlake {
    const GENERATION: Generation = Generation::Tigerlake;
}
