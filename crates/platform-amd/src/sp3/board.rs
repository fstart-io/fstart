extern crate alloc;

use fstart_driver_amd::fch::gpio::Pad;

pub use crate::sp3::silicon::{Policy, SocketPolicy};

pub mod knob {
    use fstart_driver_amd::fch::tasks::env::PowerFailState;
    use fstart_options::{Kind, Knob, Meta};

    use super::Policy;

    pub const POWER_FAIL: Knob<Policy> = Knob::new(
        Meta {
            key: "power_on_after_fail",
            form: "Power",
            label: "Restore on AC power loss",
            help: "What the system does when AC power returns.",
            kind: Kind::Enum(PowerFailState::CHOICES),
        },
        |p| p.socket.fch_env.power_fail.option(),
        |p, v| p.socket.fch_env.power_fail = PowerFailState::from_option(v),
    );
}

#[derive(Debug, Clone, Copy)]
pub struct Gpio {
    pub early: &'static [Pad],
    pub table: &'static [Pad],
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BoardError {
    Device,
    Configuration,
}

/// Options are applied after FCH reset tasks, so a knob cannot change SATA policy.
pub struct Config {
    pub policy: Policy,
    pub options: &'static [fstart_options::Knob<Policy>],
}

pub struct PolicyOptions {
    pub config: fn(crate::sp3::silicon::Generation) -> Config,
    pub generation: crate::sp3::silicon::Generation,
}

impl fstart_options::Describe for PolicyOptions {
    fn describe(&self, each: &mut dyn FnMut(fstart_options::Entry)) {
        let config = (self.config)(self.generation);
        fstart_options::describe(config.options, &config.policy, each);
    }
}
