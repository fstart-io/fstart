use fstart_options::{Kind, Knob, Meta};

#[derive(Clone, Copy, Default)]
pub struct Options {
    /// Voltage reduction in 12.5 mV steps. Zero retains stock voltage.
    pub undervolt_steps: u8,
}

impl Options {
    pub const STOCK: Self = Self { undervolt_steps: 0 };

    /// Apply before the CPUs are set up and before emitting their ACPI tables.
    pub fn apply(self) {
        fstart_arch::x86::cpu::intel::speedstep::set_undervolt_steps(self.undervolt_steps);
    }
}

pub const UNDERVOLT: Knob<Options> = Knob::new(
    Meta {
        key: "cpu_undervolt",
        form: "Power",
        label: "CPU undervolt (12.5 mV steps)",
        help: "Lower CPU P-state voltage by 0 to 150 mV. May cause instability; zero uses stock voltage.",
        kind: Kind::Number {
            min: 0,
            max: 12,
            step: 1,
        },
    },
    |o: &Options| o.undervolt_steps.into(),
    |o: &mut Options, value| o.undervolt_steps = value as u8,
);
