use crate::gma::GmaInitConfig;
use crate::gma::error::GmaError;
use crate::gma::mmio::Mmio;
use crate::gma::mode::Mode;
use crate::gma::port_detect;
use crate::gma::state::GenerationState;
use crate::gma::types::{Cpu, Generation, Pipe, Port};

/// Select a pipe within the existing generation's routing constraints.
/// libgfxinit's `Scan_Ports` hands out the pipes in order; only pre-i965
/// LVDS needs pipe B, and G45 ports may be limited to some pipes. Connector
/// probing and framebuffer sizing do not need to know these restrictions.
pub(crate) fn output_pipe<G: GenerationOps>(
    cpu: Cpu,
    port: Port,
    _mode: Mode,
    available: &[Pipe],
) -> Result<Pipe, GmaError> {
    let pipe = match G::GENERATION {
        // Pre-i965 LVDS needs pipe B; libgfxinit swaps it there.
        Generation::I945 => crate::gma::port::pipe_for_legacy_gmch_port(port)?,
        // libgfxinit `Scan_Ports`: probed outputs take the pipes in order.
        Generation::G45 => *available
            .iter()
            .find(|pipe| crate::gma::port::legacy_gmch_port_can_use_pipe(cpu, port, **pipe))
            .ok_or(GmaError::UnsupportedPort)?,
        Generation::Skylake
            if !matches!(
                port,
                Port::Edp
                    | Port::DpB
                    | Port::DpC
                    | Port::DpD
                    | Port::HdmiB
                    | Port::HdmiC
                    | Port::HdmiD
            ) =>
        {
            return Err(GmaError::UnsupportedPort);
        }
        _ => *available.first().ok_or(GmaError::UnsupportedPort)?,
    };
    if available.contains(&pipe) {
        Ok(pipe)
    } else {
        Err(GmaError::UnsupportedPort)
    }
}

pub(crate) trait GenerationOps: sealed::Sealed {
    const GENERATION: Generation;

    fn init_display(_ctx: &mut crate::gma::GmaContext<'_>, _mode: Mode) -> Result<(), GmaError> {
        Err(GmaError::UnsupportedPlatform)
    }

    /// Disable one pipe's display controller and its output port.
    ///
    /// libgfxinit's `Update_Outputs` disables only the pipes whose
    /// configuration changed; enabling a second output must not tear down the
    /// first. Generation code implements this per pipe and port.
    fn disable_output(
        _mmio: &Mmio,
        _cpu: Cpu,
        _pipe: Pipe,
        _port: Port,
        _state: &mut GenerationState,
    ) -> Result<(), GmaError> {
        Err(GmaError::UnsupportedPlatform)
    }

    fn clean(_mmio: &Mmio, _cpu: Cpu) {}

    fn prepare_port_probe(
        _mmio: &Mmio,
        _cpu: Cpu,
        _outputs: &[crate::gma::config::OutputConfig],
        _vbt: Option<&[u8]>,
    ) {
    }

    fn cleanup_unused_panel_probe(
        _mmio: &Mmio,
        _cpu: Cpu,
        _outputs: &[crate::gma::config::OutputConfig],
        _resolved_ports: &[Option<Port>],
    ) {
    }

    fn initialize(
        mmio: &Mmio,
        cpu: Cpu,
        _config: &GmaInitConfig<'_>,
        _state: &mut GenerationState,
    ) {
        Self::clean(mmio, cpu);
    }

    /// Whether `port` can drive `mode`; probing takes the first EDID mode
    /// that passes.
    fn accepts_mode(_cpu: Cpu, _port: Port, _mode: &Mode) -> bool {
        true
    }

    /// Whether [`Self::hotplug_detect`] reports events of `port`. Without
    /// them, a port that failed is probed again at the hotplug poll cadence.
    fn has_hotplug(_port: Port) -> bool {
        true
    }

    fn hotplug_detect(mmio: &Mmio, port: Port) -> Result<bool, GmaError> {
        match Self::GENERATION {
            Generation::I945 | Generation::G45 => port_detect::hotplug_detect(mmio, port),
            Generation::Ironlake => Ok(ironlake::port_detect::hotplug_detect(mmio, port)),
            Generation::Haswell | Generation::Skylake => {
                port_detect::ddi_hotplug(mmio, Self::GENERATION, port)
            }
            Generation::Broxton | Generation::Tigerlake => Err(GmaError::UnsupportedPlatform),
        }
    }

    fn prepare_panel_probe(mmio: &Mmio, config: &GmaInitConfig<'_>, _state: &mut GenerationState) {
        if matches!(Self::GENERATION, Generation::I945 | Generation::G45)
            && config
                .outputs
                .iter()
                .any(|output| output.enabled && output.port == Port::Lvds)
        {
            g45::prepare_panel_probe(mmio, config.vbt);
        }
    }

    fn before_probe(_mmio: &Mmio, _port: Port, _state: &mut GenerationState) {}

    fn release_unused_panel(mmio: &Mmio, _state: &mut GenerationState) {
        if matches!(Self::GENERATION, Generation::I945 | Generation::G45) {
            g45::panel_backlight_off(mmio);
            g45::panel_power_off(mmio);
        }
    }
}

pub(crate) mod sealed {
    pub trait Sealed {}
}

pub mod broxton;
pub mod g45;
pub mod haswell;
pub use haswell::Haswell;
pub mod i945;
pub mod ironlake;
pub mod skylake;
pub mod tigerlake;
