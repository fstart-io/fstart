// SPDX-License-Identifier: MIT OR Apache-2.0
//! Generate both the FCH GPIO event resources and the matching dispatch
//! from one board wiring table. A pin may wake the SoC without a target.
extern crate alloc;
use crate::fch::gpio::{Pin, Trigger};
use alloc::{vec, vec::Vec};
use fstart_acpi::{
    Aml, AmlError, RawAml,
    aml::{Arg, Equal, If, Method, Name, Notify, Path, ResourceTemplate},
    aml_linker::scope_vec,
    descriptors::gpio::{GpioInt, GpioIntMode, GpioIntPolarity, GpioPinConfig},
    ext::cond_ref_of::CondRefOf,
};

pub struct WakePin<'a> {
    pub pin: Pin,
    pub trigger: Trigger,
    pub targets: &'a [&'a str],
}

pub fn gpio_events(pins: &[WakePin<'_>]) -> Result<Vec<u8>, AmlError> {
    use GpioIntMode::{Edge, Level};
    use GpioIntPolarity::{ActiveBoth, ActiveHigh, ActiveLow};
    let aei_ints: Vec<_> = pins
        .iter()
        .map(|p| {
            let (mode, polarity) = match p.trigger {
                Trigger::EdgeHigh => (Edge, ActiveHigh),
                Trigger::EdgeLow => (Edge, ActiveLow),
                Trigger::LevelHigh => (Level, ActiveHigh),
                Trigger::LevelLow => (Level, ActiveLow),
                Trigger::BothEdges => (Edge, ActiveBoth),
            };
            GpioInt {
                resource_source: super::GPIO_PATH,
                pins: core::slice::from_ref(&p.pin.0),
                consumer: true,
                mode,
                polarity,
                shared: false,
                wake: true,
                pin_config: GpioPinConfig::Default,
                debounce: 0,
            }
        })
        .collect();
    let res: Vec<&dyn Aml> = aei_ints.iter().map(|g| g as &dyn Aml).collect();
    let mut body = Vec::new();
    Name::new("_AEI".into(), &ResourceTemplate::new(res)).to_aml_bytes(&mut body);

    // `_EVT(pin)`: notify the waking device, guarding optional bridges with `CondRefOf`.
    let cond_notify = |path: &str| -> Vec<u8> {
        let mut out = Vec::new();
        let target = Path::new(path);
        let cond = CondRefOf::new(&target, &fstart_acpi::NullTarget);
        let notify = Notify::new(&target, &2u8);
        If::new(&cond, vec![&notify]).to_aml_bytes(&mut out);
        out
    };
    let raw_evt = |pin_num: u32, paths: &[&str]| -> Vec<u8> {
        let chunks: Vec<Vec<u8>> = paths.iter().map(|p| cond_notify(p)).collect();
        let raw_items: Vec<RawAml<'_>> = chunks.iter().map(|c| RawAml(c)).collect();
        let refs: Vec<&dyn Aml> = raw_items.iter().map(|r| r as &dyn Aml).collect();
        let cmp = Equal::new(&Arg(0), &pin_num);
        let mut out = Vec::new();
        If::new(&cmp, refs).to_aml_bytes(&mut out);
        out
    };

    let evt_chunks: Vec<_> = pins
        .iter()
        .filter(|p| !p.targets.is_empty())
        .map(|p| raw_evt(p.pin.0.into(), p.targets))
        .collect();
    let evt_raw: Vec<RawAml<'_>> = evt_chunks.iter().map(|c| RawAml(c)).collect();
    let evt_refs: Vec<&dyn Aml> = evt_raw.iter().map(|r| r as &dyn Aml).collect();
    Method::new("_EVT".into(), 1, true, evt_refs).to_aml_bytes(&mut body);

    scope_vec("\\_SB_.GPIO", &body)
}
