//! Generation-specific Intel GMA display operations.

use crate::gma::GmaInitConfig;
use crate::gma::error::GmaError;
use crate::gma::mmio::Mmio;
use crate::gma::mode::Mode;
use crate::gma::port_detect::{self, PortDetectState};

/// GMCH port presence and hotplug ([`GenerationOps::port_detect`] for
/// i945 and G45).
pub(crate) fn legacy_gmch_port_detect(
    mmio: &Mmio,
    cpu: Cpu,
    initialize: bool,
) -> Option<PortDetectState> {
    Some(if initialize {
        port_detect::initialize_legacy_gmch(mmio, cpu)
    } else {
        port_detect::legacy_gmch_detected(mmio, cpu)
    })
}
use crate::gma::state::GenerationState;
use crate::gma::types::{Cpu, Generation, Pipe, Plane, Port};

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
        // Lynx Point's one FDI receiver takes pipe A (Linux `intel_crt_init`).
        Generation::Haswell if port == Port::Vga => {
            if !available.contains(&Pipe::A) {
                fstart_log::warn!("intel-gma: VGA needs pipe A, which another output took");
            }
            Pipe::A
        }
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

/// A display generation's modeset executor.
///
/// The chipset driver names its generation as a type ([`I945`](i945::I945),
/// [`G45`](g45::G45), [`Ironlake`](ironlake::Ironlake)), so a stage links only
/// that generation's executor; the [`Cpu`] then only picks a variant within it.
/// The generation stays internal: it is the northbridge's fact, not the board's.
#[allow(dead_code)]
pub(crate) trait GenerationOps: sealed::Sealed {
    /// Display generation implemented by this marker.
    const GENERATION: Generation;

    /// Program generation-specific display path for one mode.
    fn init_display(_ctx: &mut crate::gma::GmaContext<'_>, _mode: Mode) -> Result<(), GmaError> {
        Err(GmaError::UnsupportedPlatform)
    }

    /// Program display clocks.
    fn program_clocks(_ctx: &mut crate::gma::GmaContext<'_>, _mode: Mode) -> Result<(), GmaError> {
        Err(GmaError::UnsupportedPlatform)
    }

    /// Program pipe PLL.
    fn program_pll(
        _ctx: &mut crate::gma::GmaContext<'_>,
        _pipe: Pipe,
        _mode: Mode,
    ) -> Result<(), GmaError> {
        Err(GmaError::UnsupportedPlatform)
    }

    /// Program pipe timings.
    fn program_pipe(
        _ctx: &mut crate::gma::GmaContext<'_>,
        _pipe: Pipe,
        _mode: Mode,
    ) -> Result<(), GmaError> {
        Err(GmaError::UnsupportedPlatform)
    }

    /// Program primary plane.
    fn program_primary_plane(
        _ctx: &mut crate::gma::GmaContext<'_>,
        _plane: Plane,
    ) -> Result<(), GmaError> {
        Err(GmaError::UnsupportedPlatform)
    }

    /// Enable output port.
    fn enable_port(
        _ctx: &mut crate::gma::GmaContext<'_>,
        _port: Port,
        _pipe: Pipe,
    ) -> Result<(), GmaError> {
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

    /// Return the display to libgfxinit's `Clean_State`: every pipe, port,
    /// panel and PLL off. Used once before the first modeset, not per output.
    fn clean(_mmio: &Mmio, _cpu: Cpu) {}

    /// Prepare generation-owned connector/panel hardware before probing EDID/AUX
    /// (for example eDP panel power sequencing and display power wells on Haswell).
    fn prepare_port_probe(
        _mmio: &Mmio,
        _cpu: Cpu,
        _outputs: &[crate::gma::config::OutputConfig],
        _vbt: Option<&[u8]>,
    ) {
    }

    /// Clean up any probe-time panel power when the panel connector was not
    /// selected by mode resolution.
    fn cleanup_unused_panel_probe(
        _mmio: &Mmio,
        _cpu: Cpu,
        _outputs: &[crate::gma::config::OutputConfig],
        _resolved_ports: &[Option<Port>],
    ) {
    }

    /// libgfxinit `Initialize`, once before the first probe. Generations
    /// without more to do only clean up.
    fn initialize(
        mmio: &Mmio,
        cpu: Cpu,
        _config: &GmaInitConfig<'_>,
        _state: &mut GenerationState,
    ) {
        Self::clean(mmio, cpu);
    }

    /// libgfxinit `Port_Detect.Initialize`: the ports that may carry a
    /// display. With `initialize`, hotplug detection is (re)armed as well.
    /// `None` accepts every configured port; the GMCH port registers this
    /// could read exist only on the generations that implement it.
    fn port_detect(_mmio: &Mmio, _cpu: Cpu, _initialize: bool) -> Option<PortDetectState> {
        None
    }

    /// Whether `port` can drive `mode`; probing takes the first EDID mode
    /// that passes.
    fn accepts_mode(_cpu: Cpu, _port: Port, _mode: &Mode) -> bool {
        true
    }

    /// Whether [`Self::hotplug_detect`] reports real events. Without it, a
    /// port that failed is simply probed again at the hotplug poll cadence.
    const HOTPLUG: bool = false;

    /// libgfxinit `Port_Detect.Hotplug_Detect`: report and clear a pending
    /// hotplug event of `port`. Without hotplug detection, never.
    fn hotplug_detect(_mmio: &Mmio, _port: Port) -> Result<bool, GmaError> {
        Ok(false)
    }

    /// Power panels before probing them (libgfxinit `Scan_Ports`).
    fn prepare_panel_probe(mmio: &Mmio, config: &GmaInitConfig<'_>, _state: &mut GenerationState) {
        if config
            .outputs
            .iter()
            .any(|output| output.enabled && output.port == Port::Lvds)
        {
            g45::prepare_panel_probe(mmio, config.vbt);
        }
    }

    /// Prepare probing one port (libgfxinit `Probe_Port`).
    fn before_probe(_mmio: &Mmio, _port: Port, _state: &mut GenerationState) {}

    /// Turn off a probed panel that no pipe drives (libgfxinit `Scan_Ports`).
    fn release_unused_panel(mmio: &Mmio, _state: &mut GenerationState) {
        g45::panel_backlight_off(mmio);
        g45::panel_power_off(mmio);
    }
}

pub(crate) mod sealed {
    /// Prevent external generation implementations.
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
