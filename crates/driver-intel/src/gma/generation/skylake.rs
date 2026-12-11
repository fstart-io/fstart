//! Skylake/Kabylake Intel GMA generation support.

use crate::gma::error::GmaError;
use crate::gma::generation::{GenerationOps, sealed};
mod scanout;
use crate::gma::mmio::Mmio;
use crate::gma::types::{Generation, Pipe, Port};

/// Skylake generation marker.
pub struct Skylake;

impl sealed::Sealed for Skylake {}

impl GenerationOps for Skylake {
    const GENERATION: Generation = Generation::Skylake;

    fn init_display(
        ctx: &mut crate::gma::GmaContext<'_>,
        mode: crate::gma::mode::Mode,
    ) -> Result<(), GmaError> {
        scanout::init(ctx, mode)
    }

    fn disable_output(
        mmio: &Mmio,
        _cpu: crate::gma::types::Cpu,
        pipe: Pipe,
        port: Port,
        _state: &mut crate::gma::state::GenerationState,
    ) -> Result<(), GmaError> {
        scanout::disable(mmio, pipe, port)
    }
}

pub(crate) use scanout::{Cdclk, prepare_ports, release_unused_ports, supports_mode};

pub(crate) fn prepare(
    mmio: &Mmio,
    ports: impl Iterator<Item = Port>,
    vbt: Option<&[u8]>,
) -> Result<(), GmaError> {
    scanout::prepare(mmio, ports, vbt)
}

fn selected_port(ctx: &crate::gma::GmaContext<'_>) -> Result<Port, GmaError> {
    crate::gma::selected_enabled_port(ctx.config.outputs)
}
