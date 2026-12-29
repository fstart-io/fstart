use crate::gma::generation::{GenerationOps, sealed};
use crate::gma::types::Generation;

pub struct Tigerlake;

impl sealed::Sealed for Tigerlake {}

impl GenerationOps for Tigerlake {
    const GENERATION: Generation = Generation::Tigerlake;
}
