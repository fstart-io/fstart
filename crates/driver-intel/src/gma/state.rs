//! Persistent display-output state modeled after libgfxinit `Update_Outputs`.
//!
//! The state object keeps the currently active pipe/output configuration and
//! hotplug wait flags separate from board policy.  The legacy `init()` entry
//! uses a temporary state for backwards compatibility, while chipset drivers
//! that need repeated display updates can retain [`GmaDisplayState`] and call
//! [`GmaDisplayState::update_outputs`].

use crate::gma::config::OutputConfig;
use crate::gma::error::GmaError;
use crate::gma::framebuffer::SurfaceConfig;
use crate::gma::generation::GenerationOps;
use crate::gma::mmio::Mmio;
use crate::gma::mode::Mode;
use crate::gma::pci::GmaResources;
use crate::gma::scaler::{self, ScalerPlan};
use crate::gma::types::{Cpu, Generation, Pipe, Port};
use crate::gma::{
    GmaInitConfig, GmaInitResult, caps_for, disable_generation_output, init_candidate,
};

const MAX_PORTS: usize = 8;
const PIPE_COUNT: usize = 3;
/// libgfxinit waits roughly 333ms between hotplug re-probes.
pub const HPD_RECHECK_DELAY_US: u64 = 333_000;

/// Current or requested configuration for one display pipe.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PipeOutputConfig {
    /// Pipe programmed for this output.
    pub pipe: Pipe,
    /// Output port driven by the pipe.
    pub port: Port,
    /// Active mode.
    pub mode: Mode,
    /// Framebuffer surface used by the primary plane.
    pub surface: SurfaceConfig,
}

impl PipeOutputConfig {
    const fn pipe_index(pipe: Pipe) -> usize {
        match pipe {
            Pipe::A => 0,
            Pipe::B => 1,
            Pipe::C => 2,
        }
    }
}

/// Generation state that outlives one output, like libgfxinit's package
/// state: the panel sequencer's timers and the split-PCH PLL use counts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) struct GenerationState {
    /// libgfxinit `Panel` state.
    pub panel: crate::gma::panel::PanelState,
    /// Ironlake-generation PCH PLL allocation.
    pub dplls: crate::gma::generation::ironlake::DpllState,
}

/// Result of one `update_outputs` transition.
#[derive(Debug, Clone, Copy)]
pub struct UpdateOutputsResult {
    /// First successfully enabled framebuffer, suitable for payload handoff.
    pub primary: Option<GmaInitResult>,
    /// Number of outputs enabled by the transition.
    pub enabled_outputs: usize,
}

/// Persistent output state for repeated display updates.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GmaDisplayState {
    current: [Option<PipeOutputConfig>; PIPE_COUNT],
    wait_for_hpd: [Option<Port>; MAX_PORTS],
    wait_for_hpd_deadline_us: [u64; MAX_PORTS],
    wait_for_hpd_len: usize,
    /// Whether the one-time libgfxinit `Initialize` has run.
    clean: bool,
    /// Generation state kept across updates.
    generation: GenerationState,
}

impl Default for GmaDisplayState {
    fn default() -> Self {
        Self::new()
    }
}

/// Whether `G` is Gen9, whose display engine (CDCLK, DDI buffers) the
/// update manages besides the pipes. A constant, so the other generations
/// link none of it.
const fn is_gen9<G: GenerationOps>() -> bool {
    matches!(G::GENERATION, Generation::Skylake)
}

impl GmaDisplayState {
    /// Create an empty display state.
    pub const fn new() -> Self {
        Self {
            current: [None; PIPE_COUNT],
            wait_for_hpd: [None; MAX_PORTS],
            wait_for_hpd_deadline_us: [0; MAX_PORTS],
            wait_for_hpd_len: 0,
            clean: false,
            generation: GenerationState {
                panel: crate::gma::panel::PanelState::new(),
                dplls: crate::gma::generation::ironlake::DpllState::new(),
            },
        }
    }

    /// Return the current config for a pipe.
    pub const fn current(&self, pipe: Pipe) -> Option<PipeOutputConfig> {
        self.current[PipeOutputConfig::pipe_index(pipe)]
    }

    /// Return true when the state is waiting for a hotplug event before trying `port` again.
    pub const fn waits_for_hpd(&self, port: Port) -> bool {
        let mut index = 0usize;
        while index < self.wait_for_hpd_len {
            if let Some(wait_port) = self.wait_for_hpd[index]
                && wait_port as u8 == port as u8
            {
                return true;
            }
            index += 1;
        }
        false
    }

    /// Return the next scheduled hotplug re-probe deadline in microseconds.
    pub const fn next_hpd_poll_deadline_us(&self) -> Option<u64> {
        if self.wait_for_hpd_len == 0 {
            return None;
        }
        let mut index = 0usize;
        let mut best = u64::MAX;
        while index < self.wait_for_hpd_len {
            if self.wait_for_hpd[index].is_some() && self.wait_for_hpd_deadline_us[index] < best {
                best = self.wait_for_hpd_deadline_us[index];
            }
            index += 1;
        }
        Some(best)
    }

    /// Update outputs from board policy using libgfxinit-style old/new sequencing.
    ///
    /// This compatibility entry point probes any pending HPD wait immediately.
    /// Use [`Self::update_outputs_at`] when the caller has a firmware timer and
    /// wants libgfxinit-style 333ms hotplug polling cadence.
    pub(crate) fn update_outputs<G: GenerationOps>(
        &mut self,
        resources: &GmaResources,
        config: &GmaInitConfig<'_>,
    ) -> Result<UpdateOutputsResult, GmaError> {
        self.update_outputs_at::<G>(resources, config, u64::MAX)
    }

    /// Update outputs using `now_us` as the current monotonic time in microseconds.
    ///
    /// Time is passed in rather than read from a global so the update stays
    /// testable. Callers on hardware supply `Timer::timestamp_us()` from
    /// `fstart_core::services::timer`; `update_outputs` passes `u64::MAX` to
    /// disable hot-plug rechecking.
    pub(crate) fn update_outputs_at<G: GenerationOps>(
        &mut self,
        resources: &GmaResources,
        config: &GmaInitConfig<'_>,
        now_us: u64,
    ) -> Result<UpdateOutputsResult, GmaError> {
        crate::gma::validate_generation::<G>(config.cpu)?;
        resources.validate()?;
        use crate::gma::generation::skylake;
        let gen9 = if is_gen9::<G>() {
            if resources.gtt_mmio_size < 0x80_0000
                || resources.gtt_size > resources.gtt_mmio_size - 0x80_0000
            {
                return Err(GmaError::MmioUnavailable);
            }
            Some(crate::gma::mmio_from_validated_resources(resources))
        } else {
            None
        };
        let mmio = crate::gma::mmio_from_validated_resources(resources);
        let requested_ports = || config.outputs.iter().filter(|o| o.enabled).map(|o| o.port);
        if let Err(error) = crate::gma::validate_outputs(config.cpu, config.outputs) {
            if is_gen9::<G>()
                && let Some(gen9_mmio) = &gen9
                && requested_ports().next().is_none()
                && self.clean
            {
                let old = self.current;
                self.disable_changed_outputs::<G>(
                    resources,
                    config.cpu,
                    &old,
                    &[None; PIPE_COUNT],
                    &mmio,
                    false,
                )?;
                skylake::release_unused_ports(
                    gen9_mmio,
                    old.iter().flatten().map(|o| o.port),
                    core::iter::empty(),
                );
                return Ok(UpdateOutputsResult {
                    primary: None,
                    enabled_outputs: 0,
                });
            }
            return Err(error);
        }
        let old_configs = self.current;
        // libgfxinit `Initialize`, before probing: cleaning after `Panel.On`
        // would undo the power used for EDID. Never again for another output.
        let first_init = !self.clean;
        if first_init {
            if is_gen9::<G>()
                && let Some(gen9_mmio) = &gen9
            {
                skylake::prepare(gen9_mmio, requested_ports(), config.vbt)?;
            } else {
                G::initialize(&mmio, config.cpu, config, &mut self.generation);
            }
            self.clean = true;
        } else if is_gen9::<G>()
            && let Some(mmio) = &gen9
        {
            skylake::prepare_ports(mmio, requested_ports(), config.vbt)?;
        }
        // Arming acknowledges pending events. Later updates must leave them
        // intact for the HPD filter and unplug handling below.
        let detect = if first_init {
            crate::gma::port_detect::initialize(&mmio, config.cpu, config.outputs)
        } else {
            crate::gma::port_detect::detect(&mmio, config.cpu)
        };
        let is_panel = |port: Port| matches!(port, Port::Lvds | Port::Edp);
        let wants_panel = config
            .outputs
            .iter()
            .any(|output| output.enabled && is_panel(output.port));
        let mut generation = self.generation;
        G::prepare_panel_probe(&mmio, config, &mut generation);
        G::prepare_port_probe(&mmio, config.cpu, config.outputs, config.vbt);
        let resolved = self.resolve_requested_configs::<G>(
            resources,
            config,
            detect.as_ref(),
            |port| {
                G::before_probe(&mmio, port, &mut generation);
                let outputs = [OutputConfig {
                    port,
                    enabled: true,
                }];
                let candidate = GmaInitConfig {
                    outputs: &outputs,
                    ..*config
                };
                let mode = if is_gen9::<G>()
                    && let Some(mmio) = &gen9
                {
                    // The first EDID mode Gen9 can drive on this port.
                    let mode = crate::gma::choose_mode_where(resources, &candidate, |mode| {
                        skylake::supports_mode(mmio, *mode)
                            && (!matches!(port, Port::HdmiB | Port::HdmiC | Port::HdmiD)
                                || mode.pixel_clock_khz
                                    <= crate::gma::hdmi_max_dotclock_khz(config.cpu))
                    })?;
                    if !skylake::supports_mode(mmio, mode) {
                        return Err(GmaError::ModeUnavailable);
                    }
                    mode
                } else {
                    crate::gma::choose_mode(resources, &candidate)?
                };
                fstart_log::info!(
                    "intel-gma: connector {:?} mode {}x{}@{}kHz",
                    port,
                    mode.hdisplay,
                    mode.vdisplay,
                    mode.pixel_clock_khz
                );
                // Gen9 selects a supported complete EDID timing. Never
                // change just its dot clock, which would change the refresh.
                Ok(if is_gen9::<G>() {
                    mode
                } else {
                    crate::gma::clamp_hdmi_dotclock(config.cpu, port, mode)
                })
            },
            |port| sibling_has_edid(resources, config, port),
        );
        self.generation = generation;
        if wants_panel
            && !resolved
                .as_ref()
                .is_ok_and(|outputs| outputs.iter().flatten().any(|output| is_panel(output.port)))
        {
            G::release_unused_panel(&mmio, &mut self.generation);
        }
        let resolved_ports = match &resolved {
            Ok(outputs) => [
                outputs[0].map(|output| output.port),
                outputs[1].map(|output| output.port),
                outputs[2].map(|output| output.port),
            ],
            Err(_) => [None; PIPE_COUNT],
        };
        G::cleanup_unused_panel_probe(&mmio, config.cpu, config.outputs, &resolved_ports);
        let mut new_configs = match resolved {
            Ok(configs) => configs,
            Err(GmaError::UnsupportedPort | GmaError::ModeUnavailable) if is_gen9::<G>() => {
                [None; PIPE_COUNT]
            }
            Err(error) => return Err(error),
        };
        self.apply_hpd_filter::<G>(&mmio, &mut new_configs, now_us);

        let clock = gen9
            .as_ref()
            .filter(|_| is_gen9::<G>())
            .zip(
                new_configs
                    .iter()
                    .flatten()
                    .map(|o| o.mode.pixel_clock_khz)
                    .max(),
            )
            .map(|(mmio, peak)| skylake::Cdclk::for_outputs(mmio, peak).map(|clock| (mmio, clock)))
            .transpose()?;
        // All live pipes share CDCLK; unchanged pipes only need to come down
        // if the common clock is about to change.
        let switch_clock = clock.is_some_and(|(mmio, clock)| !clock.is_current(mmio));
        self.disable_changed_outputs::<G>(
            resources,
            config.cpu,
            &old_configs,
            &new_configs,
            &mmio,
            switch_clock,
        )?;
        if let Some((mmio, clock)) = clock {
            clock.apply(mmio)?;
        }

        let mapped = if is_gen9::<G>() {
            &old_configs
        } else {
            &self.current
        };
        if let Some(output) = new_configs.iter().flatten().next()
            && !mapped
                .iter()
                .flatten()
                .any(|current| current.surface == output.surface)
        {
            crate::gma::prepare_framebuffer(resources, config.cpu, &output.surface)?;
        }

        let mut primary = None;
        let mut enabled_outputs = 0usize;
        let mut last_error = GmaError::UnsupportedPort;
        for (pipe_index, new_config) in new_configs.iter().copied().enumerate() {
            let Some(new_config) = new_config else {
                continue;
            };
            match self.current[pipe_index] {
                Some(current) if !full_update(current, new_config) => {
                    enabled_outputs += 1;
                    if primary.is_none() {
                        primary = Some(GmaInitResult {
                            framebuffer: current.surface.to_framebuffer_info(),
                        });
                    }
                }
                _ => {
                    let candidate_outputs = [OutputConfig {
                        port: new_config.port,
                        enabled: true,
                    }];
                    let candidate_config = GmaInitConfig {
                        cpu: config.cpu,
                        outputs: &candidate_outputs,
                        framebuffer: config.framebuffer,
                        vbt: config.vbt,
                    };
                    let _ = G::hotplug_detect(&mmio, new_config.port);
                    match init_candidate::<G>(
                        resources,
                        &candidate_config,
                        new_config.pipe,
                        new_config.mode,
                        new_config.surface,
                        &mut self.generation,
                    ) {
                        Ok(result) => {
                            self.current[pipe_index] = Some(new_config);
                            self.clear_wait_for_hpd(new_config.port);
                            enabled_outputs += 1;
                            if primary.is_none() {
                                primary = Some(result);
                            }
                        }
                        Err(err) => {
                            fstart_log::warn!(
                                "intel-gma: connector {:?} enable failed (code {})",
                                new_config.port,
                                err as u8
                            );
                            last_error = err;
                            self.current[pipe_index] = None;
                            self.set_wait_for_hpd_at(new_config.port, now_us);
                            // Only the failed pipe's output is torn down; other
                            // outputs must survive.
                            if let Ok(pipe) = pipe_from_index(pipe_index) {
                                let stopped = disable_generation_output::<G>(
                                    resources,
                                    config.cpu,
                                    pipe,
                                    new_config.port,
                                    &mut self.generation,
                                );
                                if is_gen9::<G>()
                                    && let Err(error) = stopped
                                {
                                    // Nothing may reuse this pipe or change CDCLK until teardown succeeds.
                                    self.current[pipe_index] = Some(new_config);
                                    return Err(error);
                                }
                            }
                        }
                    }
                }
            }
        }

        if is_gen9::<G>()
            && let Some(mmio) = &gen9
        {
            skylake::release_unused_ports(
                mmio,
                requested_ports().chain(old_configs.iter().flatten().map(|o| o.port)),
                self.current.iter().flatten().map(|o| o.port),
            );
        }
        if enabled_outputs == 0 {
            Err(last_error)
        } else {
            Ok(UpdateOutputsResult {
                primary,
                enabled_outputs,
            })
        }
    }

    fn resolve_requested_configs<G: GenerationOps>(
        &self,
        resources: &GmaResources,
        config: &GmaInitConfig<'_>,
        detect: Option<&crate::gma::port_detect::PortDetectState>,
        mut probe: impl FnMut(Port) -> Result<Mode, GmaError>,
        mut has_edid: impl FnMut(Port) -> bool,
    ) -> Result<[Option<PipeOutputConfig>; PIPE_COUNT], GmaError> {
        let mut modes = [None; PIPE_COUNT];
        // Pipe of the first output that got a mode: coreboot's default
        // framebuffer pipe.
        let mut fb_pipe = None;
        let mut new_configs = [None; PIPE_COUNT];
        let mut saw_enabled = false;
        let mut last_error = GmaError::UnsupportedPort;

        for output in config.outputs.iter().filter(|output| output.enabled) {
            saw_enabled = true;
            if let Some(detect) = detect
                && !detect.is_valid(output.port)
            {
                last_error = GmaError::ModeUnavailable;
                continue;
            }
            let sibling = crate::gma::port::sibling_port(config.cpu, output.port);
            if modes
                .iter()
                .flatten()
                .any(|(port, _)| *port == output.port || Some(*port) == sibling)
            {
                continue;
            }
            match probe(output.port).and_then(|mode| {
                // libgfxinit `Probe_Port`: DP and HDMI share the pins of one
                // digital port. If both answer with an EDID (both cables on a
                // ThinkPad dock, say), drive neither: a display could get the
                // wrong signal.
                if let Some(sibling) = sibling
                    && has_edid(sibling)
                {
                    fstart_log::warn!(
                        "intel-gma: {:?} and {:?} share pins and both have a display",
                        output.port,
                        sibling
                    );
                    return Err(GmaError::InvalidConfig);
                }
                let available: heapless::Vec<_, PIPE_COUNT> = caps_for(config.cpu)
                    .pipes
                    .iter()
                    .copied()
                    .filter(|pipe| modes[PipeOutputConfig::pipe_index(*pipe)].is_none())
                    .collect();
                crate::gma::generation::output_pipe::<G>(config.cpu, output.port, mode, &available)
                    .map(|pipe| (pipe, mode))
            }) {
                Ok((pipe, mode)) => {
                    modes[PipeOutputConfig::pipe_index(pipe)] = Some((output.port, mode));
                    fb_pipe.get_or_insert(pipe);
                }
                Err(err) => {
                    fstart_log::info!(
                        "intel-gma: connector {:?} not selected (code {})",
                        output.port,
                        err as u8
                    );
                    last_error = err;
                }
            }
        }

        if !saw_enabled {
            return Err(GmaError::UnsupportedPort);
        }
        let (width, height) = modes
            .iter()
            .flatten()
            .map(|(_, mode)| (u32::from(mode.hdisplay), u32::from(mode.vdisplay)))
            .reduce(|(width, height), (w, h)| (width.min(w), height.min(h)))
            .ok_or(last_error)?;
        // A pipe without a scaler shows the framebuffer only at its own size.
        // An analog monitor takes the standard timing of that size instead,
        // which mirrors it with the panel; coreboot's text mode does the same
        // with 640x400 on an unscalable VGA output.
        for (index, entry) in modes.iter_mut().enumerate() {
            if let Some((Port::Vga, mode)) = entry
                && !scaler::pipe_can_scale(config.cpu, pipe_from_index(index)?)
                && (u32::from(mode.hdisplay), u32::from(mode.vdisplay)) != (width, height)
                && let (Ok(w), Ok(h)) = (u16::try_from(width), u16::try_from(height))
                && let Some(dmt) = crate::gma::edid::dmt_mode(w, h, 60)
            {
                *mode = dmt;
            }
        }
        let mut framebuffer = config.framebuffer;
        // Like coreboot's hires_fb glue: one minimum-sized framebuffer, not
        // independent native-sized surfaces at the same physical address.
        framebuffer.width = width;
        framebuffer.height = height;
        // Keep the default pipe usable: one that still cannot scale needs a
        // framebuffer of exactly its mode. Outputs that would then have to
        // downscale are dropped below, as in coreboot.
        if let Some(pipe) = fb_pipe.filter(|pipe| !scaler::pipe_can_scale(config.cpu, *pipe))
            && let Some((_, mode)) = modes[PipeOutputConfig::pipe_index(pipe)]
        {
            let mut native = framebuffer;
            native.width = u32::from(mode.hdisplay);
            native.height = u32::from(mode.vdisplay);
            if crate::gma::gtt::choose_framebuffer_surface(resources, &native).is_ok() {
                framebuffer = native;
            }
        }
        if framebuffer.preferred_mode == crate::gma::PreferredMode::Fixed
            && framebuffer.scaling != scaler::ScalingPolicy::None
        {
            framebuffer.width = config.framebuffer.width;
            framebuffer.height = config.framebuffer.height;
        }
        framebuffer.stride = Some(
            framebuffer
                .width
                .checked_add(framebuffer.start_x)
                .and_then(|width| {
                    width.checked_next_multiple_of(framebuffer.tiling.tile_width_units())
                })
                .ok_or(GmaError::InvalidConfig)?,
        );
        framebuffer.v_stride = Some(
            framebuffer
                .height
                .checked_add(framebuffer.start_y)
                .and_then(|height| height.checked_next_multiple_of(framebuffer.tiling.tile_rows()))
                .ok_or(GmaError::InvalidConfig)?,
        );
        // Explicit pitches remain board policy; malformed or too-small
        // pitches fail SurfaceConfig validation rather than being hidden.
        framebuffer.stride = config.framebuffer.stride.or(framebuffer.stride);
        framebuffer.v_stride = config.framebuffer.v_stride.or(framebuffer.v_stride);
        let surface = crate::gma::gtt::choose_framebuffer_surface(resources, &framebuffer)?;
        let mut fitter_owner = None;
        for (index, candidate) in modes.into_iter().enumerate() {
            let Some((port, mode)) = candidate else {
                continue;
            };
            let pipe = pipe_from_index(index)?;
            let plan =
                ScalerPlan::resolve(config.cpu, pipe, surface, mode, config.framebuffer.scaling);
            if let Err(error) = plan.validate_future_enablement() {
                last_error = error;
                continue;
            }
            if plan.requires_scaling && scaler::caps_for(config.cpu).single_global_scaler {
                // Gen3's fitter is physically wired to B; i965 can select its
                // owner, but cannot scale both pipes simultaneously.
                if (G::GENERATION == Generation::I945 && pipe != Pipe::B)
                    || !plan.can_reserve_global(fitter_owner)
                {
                    fstart_log::warn!(
                        "intel-gma: pipe {} cannot reserve the shared fitter",
                        index as u8
                    );
                    last_error = GmaError::InvalidConfig;
                    continue;
                }
                fitter_owner = Some(pipe);
            }
            new_configs[index] = Some(PipeOutputConfig {
                pipe,
                port,
                mode,
                surface,
            });
        }
        if new_configs.iter().all(Option::is_none) {
            return Err(last_error);
        }
        Ok(new_configs)
    }

    fn apply_hpd_filter<G: GenerationOps>(
        &mut self,
        mmio: &Mmio,
        new_configs: &mut [Option<PipeOutputConfig>; PIPE_COUNT],
        now_us: u64,
    ) {
        for config in new_configs.iter_mut() {
            let Some(pipe_config) = config else {
                continue;
            };
            if self.waits_for_hpd(pipe_config.port) {
                if !self.hpd_poll_due(pipe_config.port, now_us) {
                    *config = None;
                    continue;
                }
                match G::hotplug_detect(mmio, pipe_config.port) {
                    Ok(true) => self.clear_wait_for_hpd(pipe_config.port),
                    Ok(false) | Err(_) => {
                        self.set_wait_for_hpd_at(pipe_config.port, now_us);
                        *config = None;
                    }
                }
            }
        }
    }

    fn disable_changed_outputs<G: GenerationOps>(
        &mut self,
        resources: &GmaResources,
        cpu: Cpu,
        old_configs: &[Option<PipeOutputConfig>; PIPE_COUNT],
        new_configs: &[Option<PipeOutputConfig>; PIPE_COUNT],
        mmio: &Mmio,
        switch_clock: bool,
    ) -> Result<(), GmaError> {
        for pipe_index in 0..PIPE_COUNT {
            let Some(current) = old_configs[pipe_index] else {
                continue;
            };
            let unplug_detected = G::hotplug_detect(mmio, current.port).unwrap_or(false);
            if switch_clock
                || unplug_detected
                || new_configs[pipe_index]
                    .map(|new| full_update(current, new))
                    .unwrap_or(true)
            {
                if let Ok(pipe) = pipe_from_index(pipe_index) {
                    let stopped = disable_generation_output::<G>(
                        resources,
                        cpu,
                        pipe,
                        current.port,
                        &mut self.generation,
                    );
                    if is_gen9::<G>() {
                        stopped?;
                    }
                }
                self.current[pipe_index] = None;
                if unplug_detected {
                    self.set_wait_for_hpd_at(current.port, u64::MAX);
                }
            }
        }
        Ok(())
    }

    fn set_wait_for_hpd_at(&mut self, port: Port, now_us: u64) {
        let deadline = now_us.saturating_add(HPD_RECHECK_DELAY_US);
        let mut index = 0usize;
        while index < self.wait_for_hpd_len {
            if self.wait_for_hpd[index]
                .map(|wait_port| wait_port as u8 == port as u8)
                .unwrap_or(false)
            {
                self.wait_for_hpd_deadline_us[index] = deadline;
                return;
            }
            index += 1;
        }
        if self.wait_for_hpd_len >= self.wait_for_hpd.len() {
            return;
        }
        self.wait_for_hpd[self.wait_for_hpd_len] = Some(port);
        self.wait_for_hpd_deadline_us[self.wait_for_hpd_len] = deadline;
        self.wait_for_hpd_len += 1;
    }

    fn hpd_poll_due(&self, port: Port, now_us: u64) -> bool {
        let mut index = 0usize;
        while index < self.wait_for_hpd_len {
            if self.wait_for_hpd[index]
                .map(|wait_port| wait_port as u8 == port as u8)
                .unwrap_or(false)
            {
                return now_us >= self.wait_for_hpd_deadline_us[index];
            }
            index += 1;
        }
        true
    }

    fn clear_wait_for_hpd(&mut self, port: Port) {
        let mut write = 0usize;
        let mut read = 0usize;
        while read < self.wait_for_hpd_len {
            if self.wait_for_hpd[read]
                .map(|wait_port| wait_port as u8 != port as u8)
                .unwrap_or(false)
            {
                self.wait_for_hpd[write] = self.wait_for_hpd[read];
                self.wait_for_hpd_deadline_us[write] = self.wait_for_hpd_deadline_us[read];
                write += 1;
            }
            read += 1;
        }
        let new_len = write;
        while write < self.wait_for_hpd_len {
            self.wait_for_hpd[write] = None;
            self.wait_for_hpd_deadline_us[write] = 0;
            write += 1;
        }
        self.wait_for_hpd_len = new_len;
    }
}

/// Whether the port sharing `sibling`'s pins has a readable EDID.
fn sibling_has_edid(resources: &GmaResources, config: &GmaInitConfig<'_>, sibling: Port) -> bool {
    if crate::gma::validate_outputs(
        config.cpu,
        &[OutputConfig {
            port: sibling,
            enabled: true,
        }],
    )
    .is_err()
    {
        return false;
    }
    let outputs = [OutputConfig {
        port: sibling,
        enabled: true,
    }];
    crate::gma::edid_mode(
        resources,
        &GmaInitConfig {
            outputs: &outputs,
            ..*config
        },
    )
    .is_ok()
}

fn full_update(current: PipeOutputConfig, new_config: PipeOutputConfig) -> bool {
    current.port != new_config.port
        || current.mode != new_config.mode
        || current.surface != new_config.surface
}

/// Map a pipe array index back to a pipe.
const fn pipe_from_index(index: usize) -> Result<Pipe, GmaError> {
    match index {
        0 => Ok(Pipe::A),
        1 => Ok(Pipe::B),
        2 => Ok(Pipe::C),
        _ => Err(GmaError::InvalidConfig),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gma::PreferredMode;
    use crate::gma::framebuffer::{FramebufferConfig, PixelFormat};
    use crate::gma::generation::{
        broxton::Broxton, g45::G45, haswell::Haswell, i945::I945, ironlake::Ironlake,
        skylake::Skylake, tigerlake::Tigerlake,
    };
    use crate::gma::mode::FallbackMode;
    use crate::gma::pci::GmaResources;
    use crate::gma::scaler::ScalingPolicy;
    use crate::gma::types::PciAddress;
    use fstart_core::typed::mmio32;

    impl GmaDisplayState {
        /// Plan with the executor of `config.cpu`'s own generation.
        fn resolve_for_cpu(
            &self,
            resources: &GmaResources,
            config: &GmaInitConfig<'_>,
            detect: Option<&crate::gma::port_detect::PortDetectState>,
            probe: impl FnMut(Port) -> Result<Mode, GmaError>,
            has_edid: impl FnMut(Port) -> bool,
        ) -> Result<[Option<PipeOutputConfig>; PIPE_COUNT], GmaError> {
            let (r, c, d, p, h) = (resources, config, detect, probe, has_edid);
            match caps_for(config.cpu).generation {
                Generation::I945 => self.resolve_requested_configs::<I945>(r, c, d, p, h),
                Generation::G45 => self.resolve_requested_configs::<G45>(r, c, d, p, h),
                Generation::Ironlake => self.resolve_requested_configs::<Ironlake>(r, c, d, p, h),
                Generation::Haswell => self.resolve_requested_configs::<Haswell>(r, c, d, p, h),
                Generation::Broxton => self.resolve_requested_configs::<Broxton>(r, c, d, p, h),
                Generation::Skylake => self.resolve_requested_configs::<Skylake>(r, c, d, p, h),
                Generation::Tigerlake => self.resolve_requested_configs::<Tigerlake>(r, c, d, p, h),
            }
        }
    }

    fn resources() -> GmaResources {
        GmaResources {
            pci_bdf: PciAddress::new(0, 0, 2, 0),
            gtt_mmio_base: mmio32(0x1000),
            gtt_mmio_size: 0x80000,
            gtt_pte_base: None,
            gmadr_base: Some(0x8000_0000),
            gmadr_size: 0x1000_0000,
            stolen_base: 0x7f00_0000,
            stolen_size: 0x800000,
            gtt_size: 0x10000,
            gcfgc: None,
        }
    }

    fn framebuffer() -> FramebufferConfig {
        FramebufferConfig {
            width: 1024,
            height: 768,
            bits_per_pixel: 32,
            stride: None,
            v_stride: None,
            start_x: 0,
            start_y: 0,
            offset: 0,
            tiling: Default::default(),
            rotation: Default::default(),
            preferred_mode: PreferredMode::Fixed,
            fallback_mode: Some(FallbackMode {
                width: 1024,
                height: 768,
                refresh_hz: 60,
            }),
            scaling: ScalingPolicy::None,
        }
    }

    #[test]
    fn resolves_two_legacy_outputs_on_distinct_pipes() {
        // libgfxinit `Scan_Ports`: probed outputs take the pipes in order;
        // gen4 LVDS may use either pipe.
        for (first, second) in [(Port::Lvds, Port::Vga), (Port::Vga, Port::Lvds)] {
            let outputs = [
                OutputConfig {
                    port: first,
                    enabled: true,
                },
                OutputConfig {
                    port: second,
                    enabled: true,
                },
            ];
            let config = GmaInitConfig {
                cpu: Cpu::Gm965,
                outputs: &outputs,
                framebuffer: framebuffer(),
                vbt: None,
            };
            let configs = GmaDisplayState::new()
                .resolve_for_cpu(
                    &resources(),
                    &config,
                    None,
                    |_| Ok(Mode::XGA_1024X768_60),
                    |_| false,
                )
                .unwrap();
            assert_eq!(
                configs[PipeOutputConfig::pipe_index(Pipe::A)].unwrap().port,
                first
            );
            assert_eq!(
                configs[PipeOutputConfig::pipe_index(Pipe::B)].unwrap().port,
                second
            );
        }
    }

    #[test]
    fn i945_lvds_keeps_pipe_b() {
        let outputs = [OutputConfig {
            port: Port::Lvds,
            enabled: true,
        }];
        let config = GmaInitConfig {
            cpu: Cpu::I945GM,
            outputs: &outputs,
            framebuffer: framebuffer(),
            vbt: None,
        };
        let configs = GmaDisplayState::new()
            .resolve_for_cpu(
                &resources(),
                &config,
                None,
                |_| Ok(Mode::XGA_1024X768_60),
                |_| false,
            )
            .unwrap();
        assert!(configs[PipeOutputConfig::pipe_index(Pipe::A)].is_none());
        assert_eq!(
            configs[PipeOutputConfig::pipe_index(Pipe::B)].unwrap().port,
            Port::Lvds
        );
    }

    #[test]
    fn sibling_ports_with_two_displays_drive_neither() {
        let outputs = [
            OutputConfig {
                port: Port::DpB,
                enabled: true,
            },
            OutputConfig {
                port: Port::HdmiB,
                enabled: true,
            },
            OutputConfig {
                port: Port::Vga,
                enabled: true,
            },
        ];
        let config = GmaInitConfig {
            cpu: Cpu::Gm45,
            outputs: &outputs,
            framebuffer: framebuffer(),
            vbt: None,
        };
        let resolve = |sibling_edid: bool| {
            GmaDisplayState::new()
                .resolve_for_cpu(
                    &resources(),
                    &config,
                    None,
                    |_| Ok(Mode::XGA_1024X768_60),
                    |_| sibling_edid,
                )
                .unwrap()
        };
        let ports = |configs: [Option<PipeOutputConfig>; PIPE_COUNT]| {
            configs
                .iter()
                .flatten()
                .map(|config| config.port)
                .collect::<heapless::Vec<_, PIPE_COUNT>>()
        };
        // Only one of DP2/HDMI2 has a display: DP2 and VGA light up.
        assert_eq!(ports(resolve(false)), [Port::DpB, Port::Vga]);
        // Both have one: neither is driven.
        assert_eq!(ports(resolve(true)), [Port::Vga]);
    }

    fn native_mode(width: u16, height: u16) -> Mode {
        Mode {
            hdisplay: width,
            hsync_start: width + 24,
            hsync_end: width + 160,
            htotal: width + 320,
            vdisplay: height,
            vsync_start: height + 3,
            vsync_end: height + 9,
            vtotal: height + 40,
            ..Mode::XGA_1024X768_60
        }
    }

    fn edid_config<'a>(cpu: Cpu, outputs: &'a [OutputConfig]) -> GmaInitConfig<'a> {
        GmaInitConfig {
            cpu,
            outputs,
            framebuffer: FramebufferConfig {
                preferred_mode: PreferredMode::Edid,
                scaling: ScalingPolicy::PreserveAspect,
                ..framebuffer()
            },
            vbt: None,
        }
    }

    #[test]
    fn mirror_planning_keeps_native_timings_and_one_surface_across_generations() {
        let legacy = [
            OutputConfig {
                port: Port::Vga,
                enabled: true,
            },
            OutputConfig {
                port: Port::Lvds,
                enabled: true,
            },
        ];
        let ddi = [
            OutputConfig {
                port: Port::HdmiA,
                enabled: true,
            },
            OutputConfig {
                port: Port::HdmiB,
                enabled: true,
            },
            OutputConfig {
                port: Port::Edp,
                enabled: true,
            },
        ];
        for cpu in [
            Cpu::I945GM,
            Cpu::PineviewM,
            Cpu::Gm965,
            Cpu::Haswell,
            Cpu::Tigerlake,
        ] {
            let legacy_cpu = matches!(caps_for(cpu).generation, Generation::I945 | Generation::G45);
            let outputs = if legacy_cpu { &legacy[..] } else { &ddi[..] };
            let config = edid_config(cpu, outputs);
            let planned = GmaDisplayState::new()
                .resolve_for_cpu(
                    &resources(),
                    &config,
                    None,
                    |port| {
                        Ok(match port {
                            Port::Vga | Port::HdmiA => native_mode(800, 600),
                            Port::Lvds | Port::HdmiB => native_mode(1024, 768),
                            _ => native_mode(1280, 720),
                        })
                    },
                    |_| false,
                )
                .unwrap();
            assert_eq!(planned.iter().flatten().count(), outputs.len(), "{cpu:?}");
            let first = planned[0].unwrap();
            assert_eq!((first.surface.width, first.surface.height), (800, 600));
            for output in planned.iter().flatten() {
                assert_eq!(output.surface, first.surface);
            }
            assert_eq!(planned[1].unwrap().mode, native_mode(1024, 768));
            // Unimplemented backends remain explicit about scaling:
            // successful common planning is not hardware enablement.
            if !legacy_cpu {
                let expected = if cpu.is_haswell() {
                    Ok(())
                } else {
                    Err(GmaError::UnsupportedPlatform)
                };
                assert_eq!(
                    ScalerPlan::resolve(
                        cpu,
                        Pipe::B,
                        first.surface,
                        planned[1].unwrap().mode,
                        ScalingPolicy::PreserveAspect
                    )
                    .validate_current(),
                    expected
                );
            }
        }
    }

    #[test]
    fn haswell_edp_and_hdmi_a_mirror_without_dp_a_sibling_conflict() {
        let outputs = [
            OutputConfig {
                port: Port::Edp,
                enabled: true,
            },
            OutputConfig {
                port: Port::HdmiA,
                enabled: true,
            },
        ];
        let config = edid_config(Cpu::HaswellUlt, &outputs);
        // DDI-A (Edp/DpA) has the internal panel's EDID; DDI-B (HdmiA/DpB) has only HDMI.
        let planned = GmaDisplayState::new()
            .resolve_for_cpu(
                &resources(),
                &config,
                None,
                |port| {
                    Ok(match port {
                        Port::Edp => native_mode(1366, 768),
                        Port::HdmiA => native_mode(1920, 1080),
                        _ => return Err(GmaError::ModeUnavailable),
                    })
                },
                |sibling| sibling == Port::DpA,
            )
            .unwrap();
        let edp = planned[PipeOutputConfig::pipe_index(Pipe::A)].unwrap();
        let hdmi = planned[PipeOutputConfig::pipe_index(Pipe::B)].unwrap();
        assert_eq!(edp.port, Port::Edp);
        assert_eq!(hdmi.port, Port::HdmiA);
        assert_eq!((edp.surface.width, edp.surface.height), (1366, 768));
        assert_eq!(hdmi.surface, edp.surface);
        assert_eq!((hdmi.mode.hdisplay, hdmi.mode.vdisplay), (1920, 1080));
        assert_eq!(
            ScalerPlan::resolve(
                Cpu::HaswellUlt,
                Pipe::B,
                hdmi.surface,
                hdmi.mode,
                ScalingPolicy::PreserveAspect,
            )
            .validate_current(),
            Ok(())
        );

        // If DDI-B's actual sibling (DpB) also reports an EDID, HdmiA is rejected.
        let conflicted = GmaDisplayState::new()
            .resolve_for_cpu(
                &resources(),
                &config,
                None,
                |port| {
                    Ok(match port {
                        Port::Edp => native_mode(1366, 768),
                        Port::HdmiA => native_mode(1920, 1080),
                        _ => return Err(GmaError::ModeUnavailable),
                    })
                },
                |sibling| sibling == Port::DpB,
            )
            .unwrap();
        assert_eq!(
            conflicted[PipeOutputConfig::pipe_index(Pipe::A)]
                .unwrap()
                .port,
            Port::Edp
        );
        assert!(conflicted[PipeOutputConfig::pipe_index(Pipe::B)].is_none());
    }

    #[test]
    fn gen9_mirrors_two_connected_dp_and_hdmi_sinks_at_their_own_timings() {
        let outputs = [Port::DpB, Port::DpC, Port::HdmiD].map(|port| OutputConfig {
            port,
            enabled: true,
        });
        let mut config = edid_config(Cpu::Kabylake, &outputs);
        config.framebuffer.scaling = ScalingPolicy::PreserveAspect;
        let planned = GmaDisplayState::new()
            .resolve_for_cpu(
                &resources(),
                &config,
                None,
                |port| match port {
                    Port::DpB => Err(GmaError::ModeUnavailable),
                    Port::DpC => Ok(native_mode(1024, 768)),
                    _ => Ok(native_mode(1920, 1080)),
                },
                |_| false,
            )
            .unwrap();
        let a = planned[0].unwrap();
        let b = planned[1].unwrap();
        assert_eq!((a.port, b.port), (Port::DpC, Port::HdmiD));
        assert_eq!(b.mode, native_mode(1920, 1080));
        assert_eq!(a.surface, b.surface);
        assert!(planned[2].is_none());
    }

    #[test]
    fn absent_connectors_leave_the_other_output_at_its_native_size() {
        let outputs = [
            OutputConfig {
                port: Port::Vga,
                enabled: true,
            },
            OutputConfig {
                port: Port::Lvds,
                enabled: true,
            },
        ];
        let config = edid_config(Cpu::Gm965, &outputs);
        for absent in [Port::Lvds, Port::Vga] {
            let planned = GmaDisplayState::new()
                .resolve_for_cpu(
                    &resources(),
                    &config,
                    None,
                    |port| {
                        if port == absent {
                            Err(GmaError::ModeUnavailable)
                        } else {
                            Ok(native_mode(1280, 720))
                        }
                    },
                    |_| false,
                )
                .unwrap();
            assert_eq!(planned.iter().flatten().count(), 1);
            let output = planned.iter().flatten().next().unwrap();
            assert_ne!(output.port, absent);
            assert_eq!((output.surface.width, output.surface.height), (1280, 720));
        }
        assert_eq!(
            GmaDisplayState::new().resolve_for_cpu(
                &resources(),
                &config,
                None,
                |_| Err(GmaError::ModeUnavailable),
                |_| false
            ),
            Err(GmaError::ModeUnavailable)
        );
    }

    #[test]
    fn fixed_canvas_keeps_explicit_pitch_and_offsets() {
        let outputs = [OutputConfig {
            port: Port::Vga,
            enabled: true,
        }];
        let config = GmaInitConfig {
            cpu: Cpu::Gm965,
            outputs: &outputs,
            framebuffer: FramebufferConfig {
                width: 320,
                height: 200,
                stride: Some(512),
                v_stride: Some(256),
                start_x: 16,
                start_y: 8,
                offset: 0x4000,
                scaling: ScalingPolicy::Stretch,
                ..framebuffer()
            },
            vbt: None,
        };
        let planned = GmaDisplayState::new()
            .resolve_for_cpu(
                &resources(),
                &config,
                None,
                |_| Ok(Mode::XGA_1024X768_60),
                |_| false,
            )
            .unwrap();
        let surface = planned[0].unwrap().surface;
        assert_eq!((surface.width, surface.height), (320, 200));
        assert_eq!((surface.stride, surface.v_stride), (512, 256));
        assert_eq!(
            (surface.start_x, surface.start_y, surface.offset),
            (16, 8, 0x4000)
        );
    }

    #[test]
    fn shared_fitter_conflict_is_explicit_instead_of_overwriting_the_first_owner() {
        let outputs = [
            OutputConfig {
                port: Port::Vga,
                enabled: true,
            },
            OutputConfig {
                port: Port::Lvds,
                enabled: true,
            },
        ];
        let config = edid_config(Cpu::Gm965, &outputs);
        let planned = GmaDisplayState::new()
            .resolve_for_cpu(
                &resources(),
                &config,
                None,
                |port| {
                    Ok(if port == Port::Vga {
                        native_mode(1280, 720)
                    } else {
                        native_mode(1024, 768)
                    })
                },
                |_| false,
            )
            .unwrap();
        assert!(planned[0].is_some());
        assert!(planned[1].is_none());
    }

    #[test]
    fn unscalable_vga_mirrors_the_panel_at_a_standard_timing() {
        // i945 pipe A has no fitter: a larger VGA monitor runs the DMT
        // timing of the panel's size instead of dropping the panel.
        let outputs = [
            OutputConfig {
                port: Port::Vga,
                enabled: true,
            },
            OutputConfig {
                port: Port::Lvds,
                enabled: true,
            },
        ];
        let config = edid_config(Cpu::I945GM, &outputs);
        let planned = GmaDisplayState::new()
            .resolve_for_cpu(
                &resources(),
                &config,
                None,
                |port| {
                    Ok(if port == Port::Vga {
                        native_mode(1280, 1024)
                    } else {
                        native_mode(1024, 768)
                    })
                },
                |_| false,
            )
            .unwrap();
        let vga = planned[PipeOutputConfig::pipe_index(Pipe::A)].unwrap();
        let lvds = planned[PipeOutputConfig::pipe_index(Pipe::B)].unwrap();
        assert_eq!((vga.surface.width, vga.surface.height), (1024, 768));
        assert_eq!(vga.mode, crate::gma::edid::dmt_mode(1024, 768, 60).unwrap());
        assert_eq!(lvds.mode, native_mode(1024, 768));
        assert_eq!(vga.surface, lvds.surface);
    }

    #[test]
    fn default_pipe_without_fitter_keeps_its_native_framebuffer() {
        // Without a standard timing of the panel's size, coreboot's rule
        // applies: the unscalable VGA pipe keeps its mode, and the panel,
        // which would have to downscale, is dropped.
        let outputs = [
            OutputConfig {
                port: Port::Vga,
                enabled: true,
            },
            OutputConfig {
                port: Port::Lvds,
                enabled: true,
            },
        ];
        let config = edid_config(Cpu::I945GM, &outputs);
        let planned = GmaDisplayState::new()
            .resolve_for_cpu(
                &resources(),
                &config,
                None,
                |port| {
                    Ok(if port == Port::Vga {
                        native_mode(1280, 720)
                    } else {
                        native_mode(1000, 700)
                    })
                },
                |_| false,
            )
            .unwrap();
        let vga = planned[PipeOutputConfig::pipe_index(Pipe::A)].unwrap();
        assert_eq!((vga.surface.width, vga.surface.height), (1280, 720));
        assert!(planned[PipeOutputConfig::pipe_index(Pipe::B)].is_none());
    }

    #[test]
    fn hpd_wait_list_is_persistent_and_clearable() {
        let mut state = GmaDisplayState::new();
        state.set_wait_for_hpd_at(Port::DpA, 1_000);
        assert!(state.waits_for_hpd(Port::DpA));
        assert_eq!(state.next_hpd_poll_deadline_us(), Some(334_000));
        assert!(!state.hpd_poll_due(Port::DpA, 333_999));
        assert!(state.hpd_poll_due(Port::DpA, 334_000));
        state.clear_wait_for_hpd(Port::DpA);
        assert!(!state.waits_for_hpd(Port::DpA));
        assert_eq!(state.next_hpd_poll_deadline_us(), None);
    }

    #[test]
    fn hpd_wait_deadline_is_refreshed_on_repeated_failure() {
        let mut state = GmaDisplayState::new();
        state.set_wait_for_hpd_at(Port::DpA, 1_000);
        state.set_wait_for_hpd_at(Port::DpA, 2_000);
        assert_eq!(state.next_hpd_poll_deadline_us(), Some(335_000));
        assert_eq!(state.wait_for_hpd_len, 1);
    }

    #[test]
    fn full_update_detects_port_mode_or_surface_change() {
        let surface = SurfaceConfig::packed(0x8000_0000, 1024, 768, PixelFormat::Xrgb8888);
        let current = PipeOutputConfig {
            pipe: Pipe::A,
            port: Port::Vga,
            mode: Mode::XGA_1024X768_60,
            surface,
        };
        assert!(!full_update(current, current));
        assert!(full_update(
            current,
            PipeOutputConfig {
                port: Port::HdmiA,
                ..current
            }
        ));
    }
}
