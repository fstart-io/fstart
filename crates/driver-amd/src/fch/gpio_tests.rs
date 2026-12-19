// SPDX-License-Identifier: MIT OR Apache-2.0
use crate::fch::FchHw;
use crate::fch::testing::{Space, View, World};
use crate::fch::{ACPI_MMIO, gpio::*};

extern crate std;
use std::vec::Vec;

const CONTROL_9: u32 = ACPI_MMIO + 0x1500 + 4 * 9;
const MASTER: u32 = ACPI_MMIO + 0x15fc;
fn world() -> World {
    let world = World::default();
    world.set(
        Space::Mmio,
        CONTROL_9,
        4,
        STATUS_MASK | (1 << 17) | (1 << 22),
    );
    world.set(Space::Mmio, MASTER, 4, u32::MAX);
    world
}
fn gpio<'a>(world: &'a World, bank: &'static Bank) -> Gpio<View<'a, World>> {
    Gpio::new(*world.fch().acpi(), bank)
}
fn writes(world: &World, address: u32) -> Vec<u32> {
    world
        .writes()
        .into_iter()
        .filter(|&(_, a, ..)| a == address)
        .map(|(.., value)| value)
        .collect()
}
#[test]
fn cpm_setting_writes_bit_19_and_other_pads_keep_it() {
    let world = world();
    let gpio = gpio(&world, crate::fch::sandstone::GPIO_BANK);
    let address = ACPI_MMIO + 0x1500 + 4 * 92;
    let bit19 = Control::CPM_BIT19::SET.value;
    world.set(Space::Mmio, address, 4, bit19);
    gpio.configure(&[Pad::input(92, Pull::Down)], &[]).unwrap();
    assert_eq!(writes(&world, address)[0] & bit19, bit19);
    // Setting 0x8a8: native function 0, the pull field with a pull-up and
    // bit 19 clear, the direction kept.
    gpio.configure(&[Pad::from_cpm(Pin(92), 0x08a8)], &[])
        .unwrap();
    let pulls = Control::PULL_UP::SET.value | Control::PULL_DOWN::SET.value;
    assert_eq!(
        *writes(&world, address).last().unwrap() & (bit19 | pulls),
        Control::PULL_UP::SET.value
    );
}
#[test]
fn override_preserves_strength_clears_status_and_routes_sci() {
    let world = world();
    gpio(&world, crate::fch::sandstone::GPIO_BANK)
        .configure(
            &[Pad::output(9, true)],
            &[Pad::sci(9, Pull::Up, Trigger::LevelLow)],
        )
        .unwrap();
    let control = writes(&world, CONTROL_9);
    // Drive/reserved bits untouched, output removed, LEVEL_HIGH at the pad
    // (the SCI trigger is in the SMI bank), then the status cleared.
    let configured = (1 << 17) | (1 << 20) | (1 << 8);
    assert_eq!(control, [configured, configured | STATUS_MASK]);
    // GPIO9 is IOMUX function 0; GEVENT22 raises its SCI, low level.
    assert_eq!(writes(&world, ACPI_MMIO + 0xd09), [0]);
    assert_eq!(world.get(Space::Mmio, ACPI_MMIO + 0x240 + 22, 1), 22);
    assert_eq!(world.get(Space::Mmio, ACPI_MMIO + 0x20c, 4), 1 << 22);
    assert_eq!(world.get(Space::Mmio, ACPI_MMIO + 0x208, 4), 0);
    assert_eq!(world.get(Space::Mmio, MASTER, 4) & (1 << 28), 0);
    assert_eq!(world.get(Space::Mmio, MASTER, 4) & (1 << 30), 1 << 30);
}
#[test]
fn validate_before_first_hardware_write() {
    let world = world();
    let gpio = gpio(&world, crate::fch::sandstone::GPIO_BANK);
    for (pads, error) in [
        (
            [Pad::output(9, true), Pad::output(9, false)],
            Error::DuplicatePad,
        ),
        (
            [
                Pad::output(9, true),
                Pad::sci(16, Pull::Up, Trigger::BothEdges),
            ],
            Error::BothEdgesSci,
        ),
        (
            [Pad::output(9, true), Pad::output(63, true)],
            Error::InvalidPad,
        ),
    ] {
        assert_eq!(gpio.configure(&pads, &[]), Err(error));
    }
    assert!(world.writes().is_empty());
}
#[test]
fn banks_without_a_gpio_function_need_native_pads() {
    let world = World::default();
    let gpio = gpio(&world, crate::fch::taishan::GPIO_BANK);
    assert_eq!(
        gpio.configure(&[Pad::input(149, Pull::None)], &[]),
        Err(Error::NoGpioFunction)
    );
    let ready = Pad::native_with(149, 1, Control::DEBOUNCE.val(5));
    gpio.configure(&[ready], &[]).unwrap();
    assert_eq!(world.get(Space::Mmio, ACPI_MMIO + 0xd00 + 149, 1), 1);
    world.set(Space::Mmio, ACPI_MMIO + 0x1500 + 4 * 149, 4, 1 << 16);
    assert_eq!(gpio.get(149), Ok(true));
    assert_eq!(gpio.get(153), Err(Error::InvalidPad));
}
#[test]
fn interrupt_status_is_taken_once_without_clearing_wake_status() {
    let world = world();
    let gpio = gpio(&world, crate::fch::sandstone::GPIO_BANK);
    // Both statuses are latched; only the interrupt status is cleared.
    assert_eq!(gpio.take_interrupt_status(9), Ok(true));
    let interrupt = 1 << 28;
    assert_eq!(
        writes(&world, CONTROL_9),
        [interrupt | (1 << 17) | (1 << 22)]
    );
    world.set(Space::Mmio, CONTROL_9, 4, 1 << 29);
    assert_eq!(gpio.take_interrupt_status(9), Ok(false));
    assert_eq!(writes(&world, CONTROL_9).len(), 1);
}

/// The board's pads, as openSIL's reference board writes them: pad 26
/// and pad 10 of the remote bank at drive strength 2.
#[test]
fn perst_is_the_boards_pads_at_the_boards_strength() {
    use crate::fch::model::fch;
    let hw = fch();
    let outputs = [
        Perst {
            pin: Pin(26),
            drive_strength: 2,
        },
        Perst {
            pin: Pin(266),
            drive_strength: 2,
        },
    ];
    assert!(release_perst(&hw, &outputs));
    assert_eq!(hw.acpi.get(0x1500 + 0x68, 4), 0xc4_0000);
    assert_eq!(hw.acpi.get(0x1200 + 0x28, 4), 0xc4_0000);
    // A pad that isn't the FCH's, or a strength the field can't hold:
    // nothing is written.
    for bad in [
        Perst {
            pin: Pin(400),
            drive_strength: 2,
        },
        Perst {
            pin: Pin(27),
            drive_strength: 4,
        },
    ] {
        let hw = fch();
        assert!(!release_perst(&hw, &[outputs[0], bad]));
        assert_eq!(hw.acpi.get(0x1500 + 0x68, 4), 0);
    }
}
