//! Lenovo H8 embedded controller on board-supplied command/data ports.
//!
//! Runtime side is a faithful port of coreboot `ec/lenovo/h8`: event
//! enable bits at EC RAM 0x10..0x1f, radio/USB/LED registers, and the
//! hotkey/event configuration word. The ACPI side ports the complete DSDT
//! surface coreboot ships for this EC (`ec.asl`, `battery.asl`, `thermal.asl`,
//! `lid.asl`, `ac.asl`, `sleepbutton.asl`, `beep.asl`, `systemstatus.asl`,
//! `thinkpad.asl`) using the [`fstart_acpi_macros::acpi_dsl!`] macro.

use super::ec::{Ec, EcPorts, EcRegister};
use embedded_hal::digital::{InputPin, PinState};
use fstart_core::typed::{Io8, IoAddr};
use tock_registers::{LocalRegisterCopy, register_bitfields};

register_bitfields![u8,
    /// CONFIG0, EC RAM 0x00, 8 bits: event and hotkey reporting, thermal
    /// control.
    pub CONFIG0 [
        EVENTS_ENABLE OFFSET(1) NUMBITS(1) [],
        HOTKEY_ENABLE OFFSET(2) NUMBITS(1) [],
        STICKY_FN OFFSET(3) NUMBITS(1) [],
        SECONDARY_CHARGE_FIRST OFFSET(4) NUMBITS(1) [],
        SMM_ENABLE OFFSET(5) NUMBITS(1) [],
        THERMAL_CONTROL OFFSET(7) NUMBITS(1) []
    ],
    /// CONFIG1, EC RAM 0x01, 8 bits.
    pub CONFIG1 [
        BACKLIGHT_LID_CONTROL OFFSET(0) NUMBITS(1) [],
        ILLUMINATION OFFSET(2) NUMBITS(2) [
            Both = 0,
            Keyboard = 1,
            Thinklight = 2,
            None = 3
        ],
        ULTRABAY_POWER OFFSET(5) NUMBITS(1) []
    ],
    /// CONFIG2, EC RAM 0x02, 8 bits: the dock's USB power and speaker.
    pub CONFIG2 [
        DOCK_USB_POWER OFFSET(0) NUMBITS(1) [],
        DOCK_SPEAKER_MUTE OFFSET(1) NUMBITS(1) [],
        DOCK_SPEAKER_MUTE_POLARITY OFFSET(2) NUMBITS(1) []
    ],
    /// CONFIG3, EC RAM 0x03, 8 bits.
    pub CONFIG3 [
        DOCK_LATCH OFFSET(2) NUMBITS(1) [],
        STICKY_FNLOCK_LED OFFSET(4) NUMBITS(1) []
    ],
    /// CONFIG9, EC RAM 0x09, 8 bits: F1-F12 primary mode.
    pub CONFIG9 [
        F1_TO_F12_PRIMARY OFFSET(2) NUMBITS(1) [],
        F1_TO_F12_MEDIA OFFSET(3) NUMBITS(1) []
    ],
    /// LED control, EC RAM 0x0c, 8 bits: one LED and its mode per write.
    pub LED_CONTROL [
        SELECTOR OFFSET(0) NUMBITS(4) [
            Power = 0,
            Battery0 = 1,
            Battery1 = 2,
            Ultrabay = 4,
            FnLock = 6,
            Suspend = 7,
            Dock1 = 8,
            Dock2 = 9,
            Logo = 10,
            AcDc = 12,
            Mute = 14
        ],
        MODE OFFSET(5) NUMBITS(3) [
            Off = 0,
            On = 4,
            Pulse = 5,
            Blink = 6
        ]
    ],
    /// TrackPoint control, EC RAM 0x0b, 8 bits.
    pub TRACKPOINT_CONTROL [
        MODE OFFSET(0) NUMBITS(2) [
            Auto = 1,
            Off = 2,
            On = 3
        ]
    ],
    // Speed levels and disengaged/automatic modes match Linux thinkpad_acpi.
    /// Fan control, EC RAM 0x2f, 8 bits.
    pub FAN_CONTROL [
        LEVEL OFFSET(0) NUMBITS(3) [
            Stop = 0,
            Level1 = 1,
            Level2 = 2,
            Level3 = 3,
            Level4 = 4,
            Level5 = 5,
            Level6 = 6,
            Level7 = 7
        ],
        DISENGAGED OFFSET(6) NUMBITS(1) [],
        AUTO OFFSET(7) NUMBITS(1) []
    ],
    /// Volume control, EC RAM 0x30, 8 bits.
    pub VOLUME_CONTROL [
        LEVEL OFFSET(0) NUMBITS(4) [],
        MUTE OFFSET(6) NUMBITS(1) []
    ],
    // Beep-enable bytes are board policy; only the low-battery event is
    // documented by coreboot. Do not invent names for the other enable bits.
    /// Beep enable 0, EC RAM 0x04, 8 bits.
    pub SOUND_ENABLE0 [
        EVENTS OFFSET(0) NUMBITS(8) [],
        LOW_BATTERY OFFSET(1) NUMBITS(1) []
    ],
    /// Beep enable 1, EC RAM 0x05, 8 bits.
    pub SOUND_ENABLE1 [EVENTS OFFSET(0) NUMBITS(8) []],
    /// Beep command, EC RAM 0x06, 8 bits.
    pub SOUND_COMMAND [TONE OFFSET(0) NUMBITS(8) [Silence = 0]],
    /// Beep repeat, EC RAM 0x07, 8 bits.
    pub SOUND_REPEAT [COUNT OFFSET(0) NUMBITS(8) []],
    /// Event attention, EC RAM 0x80, 8 bits.
    pub EVENT_ATTENTION [COMMAND OFFSET(0) NUMBITS(8) [DiscardAndEnable = 1]],
    /// Keyboard backlight status, EC RAM 0x34, 8 bits.
    pub KB_BACKLIGHT_STATUS [SUPPORTED OFFSET(6) NUMBITS(1) []],
    /// Radio control, EC RAM 0x3a, 8 bits.
    pub RADIO_CONTROL [
        AUDIO_MUTE OFFSET(0) NUMBITS(1) [],
        BLUETOOTH_ENABLE OFFSET(4) NUMBITS(1) [],
        WLAN_ENABLE OFFSET(5) NUMBITS(1) [],
        WWAN_ENABLE OFFSET(6) NUMBITS(1) []
    ],
    /// UWB control, EC RAM 0x31, 8 bits.
    pub UWB_CONTROL [ENABLE OFFSET(2) NUMBITS(1) []],
    /// USB control, EC RAM 0x3b, 8 bits: USB power and the ThinkLight.
    pub USB_CONTROL [
        THINKLIGHT OFFSET(1) NUMBITS(1) [],
        POWER_ENABLE OFFSET(4) NUMBITS(1) []
    ],
    /// Fn control, EC RAM 0xce, 8 bits.
    pub FN_CONTROL [SWAP_CTRL OFFSET(4) NUMBITS(1) []],
    /// Always-on USB, EC RAM 0x0d, 8 bits.
    pub ALWAYS_ON_CONTROL [
        ENABLE OFFSET(0) NUMBITS(1) [],
        AC_ONLY OFFSET(2) NUMBITS(2) [
            AnyPower = 0,
            AcOnly = 3
        ],
        KEYBOARD_BACKLIGHT OFFSET(6) NUMBITS(2) [
            Off = 0,
            Low = 1,
            High = 2
        ]
    ],
    /// Status 1, EC RAM 0x47, 8 bits.
    pub STATUS1 [
        ULTRABAY_ABSENT OFFSET(0) NUMBITS(1) [],
        ULTRABAY_OFF OFFSET(2) NUMBITS(1) []
    ],
    /// Function specification minor version, EC RAM 0xeb, 8 bits.
    pub FUNC_SPEC_MINOR [VERSION OFFSET(0) NUMBITS(8) []],
    /// Function specification major version, EC RAM 0xef, 8 bits.
    pub FUNC_SPEC_MAJOR [VERSION OFFSET(0) NUMBITS(8) []],
    /// Dock link 2, EC RAM 0x1a, 8 bits: the second dock link (ACPI
    /// `DKR2`).
    pub DOCK_LINK2 [CONNECT OFFSET(0) NUMBITS(1) []],
    /// Wake control, EC RAM 0x32, 8 bits: the wake sources the OS armed
    /// (ACPI `WKLD` and `WKFN`).
    pub WAKE_CONTROL [
        LID OFFSET(2) NUMBITS(1) [],
        FN_KEY OFFSET(4) NUMBITS(1) []
    ],
    /// Dock link 3, EC RAM 0xfe, 8 bits: the third dock link (ACPI
    /// `DKR3`).
    pub DOCK_LINK3 [CONNECT OFFSET(4) NUMBITS(1) []]
];

// -----------------------------------------------------------------------
// Register map (coreboot h8.h)
// -----------------------------------------------------------------------

// Like PMH7, the namespace owns the index: callers cannot independently
// choose an address and a mismatched field value. The EC handshake stays in Ec.
macro_rules! ec_registers {
    ($($register:ident => $index:literal),* $(,)?) => {
        $(impl EcRegister for $register::Register {
            const INDEX: u8 = $index;
        })*
    };
}

ec_registers! {
    CONFIG0 => 0x00,
    CONFIG1 => 0x01,
    CONFIG2 => 0x02,
    CONFIG3 => 0x03,
    SOUND_ENABLE0 => 0x04,
    SOUND_ENABLE1 => 0x05,
    SOUND_COMMAND => 0x06,
    SOUND_REPEAT => 0x07,
    CONFIG9 => 0x09,
    TRACKPOINT_CONTROL => 0x0b,
    LED_CONTROL => 0x0c,
    ALWAYS_ON_CONTROL => 0x0d,
    DOCK_LINK2 => 0x1a,
    FAN_CONTROL => 0x2f,
    VOLUME_CONTROL => 0x30,
    UWB_CONTROL => 0x31,
    WAKE_CONTROL => 0x32,
    KB_BACKLIGHT_STATUS => 0x34,
    RADIO_CONTROL => 0x3a,
    USB_CONTROL => 0x3b,
    STATUS1 => 0x47,
    EVENT_ATTENTION => 0x80,
    FN_CONTROL => 0xce,
    FUNC_SPEC_MINOR => 0xeb,
    FUNC_SPEC_MAJOR => 0xef,
    DOCK_LINK3 => 0xfe,
}

/// Eight ASCII bytes of EC firmware build id, e.g. "7MHT24WW".
const BUILD_ID_BASE: u8 = 0xf0;
const BUILD_ID_LEN: usize = 8;

pub const H8_CONFIG0_EVENTS_ENABLE: u8 = CONFIG0::EVENTS_ENABLE::SET.value;
pub const H8_CONFIG0_HOTKEY_ENABLE: u8 = CONFIG0::HOTKEY_ENABLE::SET.value;
pub const H8_CONFIG0_SMM_H8_ENABLE: u8 = CONFIG0::SMM_ENABLE::SET.value;
pub const H8_CONFIG0_TC_ENABLE: u8 = CONFIG0::THERMAL_CONTROL::SET.value;

pub use LED_CONTROL::MODE::Value as H8LedMode;
pub use LED_CONTROL::SELECTOR::Value as H8Led;

/// EC queries consumed by firmware dock policy, separate from OS notifications.
#[derive(Debug, Clone, Copy)]
#[repr(u8)]
pub enum H8DockEvent {
    FnF9 = 0x18,
    AcLost = 0x27,
    DockConnected = 0x37,
    DockDisconnected = 0x50,
    DockConnectedAlternate = 0x58,
}

impl H8DockEvent {
    pub const fn from_query(value: u8) -> Option<Self> {
        if value == Self::FnF9 as u8 {
            Some(Self::FnF9)
        } else if value == Self::AcLost as u8 {
            Some(Self::AcLost)
        } else if value == Self::DockConnected as u8 {
            Some(Self::DockConnected)
        } else if value == Self::DockDisconnected as u8 {
            Some(Self::DockDisconnected)
        } else if value == Self::DockConnectedAlternate as u8 {
            Some(Self::DockConnectedAlternate)
        } else {
            None
        }
    }
}

/// Event-enable masks occupy EC RAM 0x10..0x1f.
const EVENT_ENABLE_BASE: u8 = 0x10;
const EVENT_ENABLE_REGISTERS: usize = 16;

// -----------------------------------------------------------------------
// Runtime driver
// -----------------------------------------------------------------------

/// H8 runtime operations over the caller-selected EC channel.
#[derive(Debug, Clone, Copy)]
pub struct H8 {
    channel: Ec,
}

impl H8 {
    pub const fn new(channel: Ec) -> Self {
        Self { channel }
    }

    /// Clear any stale EC output queue bytes.
    pub fn clear_out_queue(&self) {
        self.channel.clear_out_queue();
    }

    /// Enable one EC event (1..=127) in the event mask registers.
    pub fn enable_event(&self, event: u8) -> bool {
        if event > 127 {
            return false;
        }
        self.channel
            .set_bit(EVENT_ENABLE_BASE + (event >> 3), event & 7)
    }

    /// Disable one EC event.
    pub fn disable_event(&self, event: u8) -> bool {
        if event > 127 {
            return false;
        }
        self.channel
            .clear_bit(EVENT_ENABLE_BASE + (event >> 3), event & 7)
    }

    /// Program all event-enable mask registers from board policy.
    pub fn program_event_masks(&self, masks: &[u8; EVENT_ENABLE_REGISTERS]) -> bool {
        // Every register is written, also after a failed write.
        let mut ok = true;
        for (index, mask) in masks.iter().enumerate() {
            ok &= self.channel.write(EVENT_ENABLE_BASE + index as u8, *mask);
        }
        ok
    }

    fn program_config0(&self, config0: u8) -> bool {
        // The SMM window and thermal management are always on.
        self.channel.write_register::<CONFIG0::Register>(
            config0 | H8_CONFIG0_SMM_H8_ENABLE | H8_CONFIG0_TC_ENABLE,
        )
    }

    fn program_controls(&self, [config1, config2, config3]: [u8; 3]) -> bool {
        [
            self.channel.write_register::<CONFIG1::Register>(config1),
            self.channel.write_register::<CONFIG2::Register>(config2),
            self.channel.write_register::<CONFIG3::Register>(config3),
            // Without this a warm reboot leaves the LEDs off.
            self.set_led(H8Led::Power, H8LedMode::On),
        ]
        .into_iter()
        .all(core::convert::identity)
    }

    fn program_beeper_and_fan(&self, [beep0, beep1]: [u8; 2]) -> bool {
        [
            self.channel
                .write_register::<SOUND_ENABLE0::Register>(beep0),
            self.channel
                .write_register::<SOUND_ENABLE1::Register>(beep1),
            self.channel
                .write_register::<SOUND_REPEAT::Register>(SOUND_REPEAT::COUNT.val(0).value),
            self.channel
                .write_register::<SOUND_COMMAND::Register>(SOUND_COMMAND::TONE::Silence.value),
            self.channel
                .write_register::<FAN_CONTROL::Register>(FAN_CONTROL::AUTO::SET.value),
        ]
        .into_iter()
        .all(core::convert::identity)
    }

    /// coreboot `h8_enable()`: the board's devicetree registers
    /// ([`H8Config::config`], beeper and event masks), then the radios the
    /// board has, USB power, the Fn keys, charging and audio from the user's
    /// `options`. `bluetooth` is whether the Bluetooth card is fitted
    /// ([`H8Config::bdc_installed`]). The OS restores its own volume on
    /// resume.
    ///
    /// Every write is attempted, also after one is not acknowledged; returns
    /// whether all were. The H8 is also the PC/AT keyboard controller; it is
    /// left quiet for the OS.
    pub fn enable(
        &self,
        config: &H8Config,
        bluetooth: bool,
        options: &crate::options::Options,
        resume: bool,
    ) -> bool {
        let [config0, config1, config2, config3] = config.config;
        let config1 = config
            .illumination()
            .map_or(config1, |mode| mode.config1(config1));
        let beep_masks = if config.has_power_management_beeps {
            options.beep_masks(config.beep_masks)
        } else {
            config.beep_masks
        };
        self.clear_out_queue();
        let acknowledged = [
            self.program_config0(config0),
            self.program_controls([config1, config2, config3]),
            !config.has_led_logo || self.set_led(H8Led::Logo, H8LedMode::On),
            self.program_beeper_and_fan(beep_masks),
            self.program_event_masks(&config.event_masks),
            self.trackpoint_enable(true),
            self.usb_power_enable(true),
            self.wlan_enable(options.wlan),
            self.bluetooth_enable(bluetooth && options.bluetooth),
            self.wwan_enable(config.has_wwan && options.wwan),
            !config.has_uwb || self.uwb_enable(options.uwb),
            self.usb_always_on(options.usb_always_on),
            self.fn_ctrl_swap(options.fn_ctrl_swap),
            self.sticky_fn(options.sticky_fn),
            self.charge_primary_first(options.first_battery != 0),
            resume || self.volume(options.volume),
            self.audio_mute(false),
        ]
        .into_iter()
        .all(core::convert::identity);
        fstart_driver_superio::quiesce_i8042_for_os();
        acknowledged
    }

    /// coreboot `h8_enable()` for modern (MEC1653 / Skylake+) ThinkPads:
    /// explicit CONFIG0..3, board beep masks (without legacy power-management
    /// beep overrides), optional lid-logo LED, runtime keyboard-backlight
    /// probing, Fn-lock LED, and F1-F12 primary mode.
    pub fn init_modern_thinkpad(
        &self,
        cfg: &H8Config,
        options: &crate::options::Options,
    ) -> (bool, bool) {
        self.clear_out_queue();
        let kb_backlight = cfg.has_keyboard_backlight && self.keyboard_backlight_present();
        let illumination = match (cfg.has_thinklight, kb_backlight) {
            (true, true) => Some(H8Illumination::Both),
            (true, false) => Some(H8Illumination::Thinklight),
            (false, true) => Some(H8Illumination::Keyboard),
            (false, false) => {
                (cfg.has_thinklight || cfg.has_keyboard_backlight).then_some(H8Illumination::None)
            }
        };
        let [config0, config1, config2, config3] = cfg.config;
        let config1 = illumination.map_or(config1, |mode| mode.config1(config1));
        let acknowledged = [
            self.program_config0(config0) && self.enable_hotkey(true),
            self.program_controls([config1, config2, config3]),
            self.program_beeper_and_fan(cfg.beep_masks),
            !cfg.has_led_logo || self.set_led(H8Led::Logo, H8LedMode::On),
            self.program_event_masks(&cfg.event_masks),
            self.usb_always_on(options.usb_always_on),
            self.wlan_enable(options.wlan),
            self.trackpoint_enable(options.trackpoint),
            self.usb_power_enable(true),
            self.bluetooth_enable(cfg.has_bluetooth && options.bluetooth),
            self.wwan_enable(cfg.has_wwan && options.wwan),
            !cfg.has_uwb || self.uwb_enable(options.uwb),
            self.fn_ctrl_swap(options.fn_ctrl_swap),
            self.sticky_fn_with_led(options.sticky_fn, cfg.has_fnlock_led),
            !cfg.has_primary_fn_keys || self.f1_to_f12_as_primary(options.f1_to_f12_as_primary),
            self.charge_primary_first(options.first_battery != 0),
            self.audio_mute(false),
        ]
        .into_iter()
        .all(core::convert::identity);
        fstart_driver_superio::quiesce_i8042_for_os();
        (kb_backlight, acknowledged)
    }

    pub fn enable_hotkey(&self, on: bool) -> bool {
        self.channel
            .modify_register(CONFIG0::HOTKEY_ENABLE.val(on.into()))
    }

    pub fn trackpoint_enable(&self, on: bool) -> bool {
        self.channel.write_register::<TRACKPOINT_CONTROL::Register>(
            if on {
                TRACKPOINT_CONTROL::MODE::On
            } else {
                TRACKPOINT_CONTROL::MODE::Off
            }
            .value,
        )
    }

    /// Controls the radio-off pin in the WLAN MiniPCIe slot.
    pub fn wlan_enable(&self, on: bool) -> bool {
        self.channel
            .modify_register(RADIO_CONTROL::WLAN_ENABLE.val(on.into()))
    }

    /// Controls the radio-off pin of the Bluetooth module.
    pub fn bluetooth_enable(&self, on: bool) -> bool {
        self.channel
            .modify_register(RADIO_CONTROL::BLUETOOTH_ENABLE.val(on.into()))
    }

    /// Controls the radio-off pin of the WWAN MiniPCIe slot.
    pub fn wwan_enable(&self, on: bool) -> bool {
        self.channel
            .modify_register(RADIO_CONTROL::WWAN_ENABLE.val(on.into()))
    }

    /// Controls the radio-off pin in the UWB MiniPCIe slot (coreboot h8.c).
    pub fn uwb_enable(&self, on: bool) -> bool {
        self.channel
            .modify_register(UWB_CONTROL::ENABLE.val(on.into()))
    }

    pub fn audio_mute(&self, mute: bool) -> bool {
        self.channel
            .modify_register(RADIO_CONTROL::AUDIO_MUTE.val(mute.into()))
    }

    pub fn usb_power_enable(&self, on: bool) -> bool {
        self.channel
            .modify_register(USB_CONTROL::POWER_ENABLE.val(on.into()))
    }

    /// coreboot `bootblock_mainboard_early_init()`: power the USB ports
    /// through the OS channel of `config` before the EHCI debug console
    /// looks for its gadget. False when the EC did not take the command.
    pub fn early_usb_power(config: &H8Config) -> bool {
        Self::new(Ec::new(config.resources.os)).usb_power_enable(true)
    }

    pub fn fn_ctrl_swap(&self, on: bool) -> bool {
        self.channel
            .modify_register(FN_CONTROL::SWAP_CTRL.val(on.into()))
    }

    /// Sticky Fn without a Fn-lock LED (older ThinkPads, including X61).
    pub fn sticky_fn(&self, on: bool) -> bool {
        self.sticky_fn_with_led(on, false)
    }

    /// Sticky Fn with optional Fn-lock LED (`CONFIG3::STICKY_FNLOCK_LED`,
    /// coreboot `H8_HAS_FNLOCK_LED`).
    pub fn sticky_fn_with_led(&self, on: bool, has_fnlock_led: bool) -> bool {
        let ok = self
            .channel
            .modify_register(CONFIG0::STICKY_FN.val(on.into()));
        if has_fnlock_led {
            ok && self
                .channel
                .modify_register(CONFIG3::STICKY_FNLOCK_LED.val(on.into()))
        } else {
            ok
        }
    }

    /// Select F1-F12 as primary function keys (vs. multimedia keys) in
    /// `CONFIG9` bits 2-3 (coreboot `h8_f1_to_f12_as_primary`).
    pub fn f1_to_f12_as_primary(&self, primary: bool) -> bool {
        self.channel.modify_register(
            CONFIG9::F1_TO_F12_PRIMARY.val(primary.into())
                + CONFIG9::F1_TO_F12_MEDIA.val((!primary).into()),
        )
    }

    /// Query EC RAM 0x34 bit 6 for physical keyboard backlight support
    /// (coreboot `h8_kb_backlight_supported`).
    pub fn keyboard_backlight_present(&self) -> bool {
        self.channel
            .read_register::<KB_BACKLIGHT_STATUS::Register>()
            .is_some_and(|reg| reg.is_set(KB_BACKLIGHT_STATUS::SUPPORTED))
    }

    pub fn charge_primary_first(&self, primary: bool) -> bool {
        self.channel
            .modify_register(CONFIG0::SECONDARY_CHARGE_FIRST.val((!primary).into()))
    }

    /// USB power while off (coreboot `h8_usb_always_on_enable`): 0 never,
    /// 1 on AC and battery, 2 on AC only; the unrelated EC policy bits keep
    /// their value.
    pub fn usb_always_on(&self, mode: u8) -> bool {
        self.channel.modify_register(match mode {
            0 => ALWAYS_ON_CONTROL::ENABLE::CLEAR + ALWAYS_ON_CONTROL::AC_ONLY::AnyPower,
            1 => ALWAYS_ON_CONTROL::ENABLE::SET + ALWAYS_ON_CONTROL::AC_ONLY::AnyPower,
            _ => ALWAYS_ON_CONTROL::ENABLE::SET + ALWAYS_ON_CONTROL::AC_ONLY::AcOnly,
        })
    }

    /// Set the volume level (0..=14) and optional mute bit in an exact write.
    /// Unsupported level/flag encodings fail before touching the EC channel.
    pub fn volume(&self, volume: u8) -> bool {
        let value = LocalRegisterCopy::<u8, VOLUME_CONTROL::Register>::new(volume);
        let allowed = (VOLUME_CONTROL::LEVEL.val(u8::MAX) + VOLUME_CONTROL::MUTE::SET).value;
        if volume & !allowed != 0 || value.read(VOLUME_CONTROL::LEVEL) > 14 {
            return false;
        }
        self.channel
            .write_register::<VOLUME_CONTROL::Register>(volume)
    }

    /// Program an exact LED command without reading a write-only control.
    pub fn set_led(&self, led: H8Led, mode: H8LedMode) -> bool {
        self.channel.write_register::<LED_CONTROL::Register>(
            (LED_CONTROL::SELECTOR.val(led as u8) + LED_CONTROL::MODE.val(mode as u8)).value,
        )
    }

    pub fn dock_latch(&self, connected: bool) -> bool {
        self.channel
            .modify_register(CONFIG3::DOCK_LATCH.val(connected.into()))
    }

    /// coreboot `mainboard_smi_sleep()`'s test: whether the OS armed an EC
    /// wake source (EC RAM 0x32), so S3 must keep the EC wake GPE on SCI.
    pub fn wake_armed(&self) -> bool {
        self.channel
            .read_register::<WAKE_CONTROL::Register>()
            .is_some_and(|wake| wake.is_set(WAKE_CONTROL::LID) || wake.is_set(WAKE_CONTROL::FN_KEY))
    }

    /// H8's exact command discards queued events and enables channel attention.
    pub fn reset_event_attention(&self) -> bool {
        self.channel.write_register::<EVENT_ATTENTION::Register>(
            EVENT_ATTENTION::COMMAND::DiscardAndEnable.value,
        )
    }

    /// Issue a beeper command (0..=17, as exposed by thinkpad_acpi).
    pub fn beep(&self, tone: u8) -> bool {
        tone <= 17 && self.channel.write_register::<SOUND_COMMAND::Register>(tone)
    }

    /// The SMBIOS OEM string carrying the EC firmware id (coreboot
    /// `h8_smbios_strings`); `None` if the EC does not answer sensibly.
    pub fn smbios_oem_string(&self) -> Option<EcOemString> {
        let mut build_id = [0; BUILD_ID_LEN];
        for (byte, index) in build_id.iter_mut().zip(BUILD_ID_BASE..) {
            *byte = self.channel.read(index)?;
        }
        let major = self.channel.read_register::<FUNC_SPEC_MAJOR::Register>()?;
        let minor = self.channel.read_register::<FUNC_SPEC_MINOR::Register>()?;
        EcOemString::new(
            build_id,
            major.read(FUNC_SPEC_MAJOR::VERSION),
            minor.read(FUNC_SPEC_MINOR::VERSION),
        )
    }

    /// True when an ultrabay device is present (active-low STATUS1 flags).
    pub fn ultrabay_device_present(&self) -> Option<bool> {
        let status = self.channel.read_register::<STATUS1::Register>()?;
        Some(status.matches_all(STATUS1::ULTRABAY_ABSENT::CLEAR + STATUS1::ULTRABAY_OFF::CLEAR))
    }
}

const OEM_PREFIX: &[u8] = b"IBM ThinkPad Embedded Controller -[";
/// Bracketed field width; Linux `thinkpad_acpi` scans exactly this many bytes.
const OEM_FIELD_LEN: usize = 17;
const OEM_LEN: usize = OEM_PREFIX.len() + OEM_FIELD_LEN + 2;

/// `IBM ThinkPad Embedded Controller -[<build id>-<major>.<minor>]-`, padded
/// like coreboot. Linux `thinkpad_acpi` reads the EC firmware version from it
/// and uses it for EC-version quirks and direct EC thermal-sensor access.
#[derive(Debug, Clone, Copy)]
pub struct EcOemString([u8; OEM_LEN]);

impl EcOemString {
    fn new(build_id: [u8; BUILD_ID_LEN], major: u8, minor: u8) -> Option<Self> {
        if !build_id.iter().all(|byte| (0x21..0x7f).contains(byte)) {
            return None;
        }
        let mut string = [b' '; OEM_LEN];
        let (prefix, rest) = string.split_at_mut(OEM_PREFIX.len());
        let (field, suffix) = rest.split_at_mut(OEM_FIELD_LEN);
        prefix.copy_from_slice(OEM_PREFIX);
        suffix.copy_from_slice(b"]-");
        field[..BUILD_ID_LEN].copy_from_slice(&build_id);
        let mut at = BUILD_ID_LEN;
        for (separator, value) in [(b'-', major), (b'.', minor)] {
            field[at] = separator;
            at += 1;
            let digits = [value / 100, value / 10 % 10, value % 10];
            let skip = if value >= 100 {
                0
            } else if value >= 10 {
                1
            } else {
                2
            };
            for digit in &digits[skip..] {
                field[at] = b'0' + digit;
                at += 1;
            }
        }
        Some(Self(string))
    }

    pub fn as_str(&self) -> &str {
        core::str::from_utf8(&self.0).expect("ASCII by construction")
    }
}

/// H8 CONFIG1 bits 2..3 select the active illumination hardware.
#[derive(Debug, Clone, Copy)]
#[repr(u8)]
pub enum H8Illumination {
    Both = 0,
    Keyboard = 1,
    Thinklight = 2,
    None = 3,
}

impl H8Illumination {
    pub fn config1(self, config1: u8) -> u8 {
        let mut value = LocalRegisterCopy::<u8, CONFIG1::Register>::new(config1);
        value.modify(CONFIG1::ILLUMINATION.val(self as u8));
        value.get()
    }
}

// -----------------------------------------------------------------------
// Board configuration
// -----------------------------------------------------------------------

/// Board-selected bases; the H8 driver owns the auxiliary register layout.
#[derive(Debug, Clone, Copy)]
pub struct H8Resources {
    pub os: EcPorts,
    pub auxiliary_base: IoAddr<Io8>,
    /// PMH7 deep-sleep hub window (`EC_LENOVO_PMH7`); `None` omits
    /// `Device("PMH7")` from ACPI (e.g. X131e). `NonZeroU16` keeps
    /// `H8Resources` 8 bytes so `smm(self)` passes by value instead of
    /// spilling `H8Config` (and its `&str` pointers) into SMM `.data`.
    pub pmh7_base: Option<core::num::NonZeroU16>,
}

impl H8Resources {
    pub const AUXILIARY_SIZE: u16 = 0x80;
    pub const BATTERY_SIZE: u8 = 0x10;
    pub const PMH7_SIZE: u8 = 0x10;

    pub const fn new(os: EcPorts, auxiliary_base: u16, pmh7_base: u16) -> Self {
        assert!(auxiliary_base <= u16::MAX - (Self::AUXILIARY_SIZE - 1));
        assert!(pmh7_base != 0);
        assert!(pmh7_base <= u16::MAX - (Self::PMH7_SIZE as u16 - 1));
        Self {
            os,
            auxiliary_base: IoAddr::new(auxiliary_base),
            pmh7_base: core::num::NonZeroU16::new(pmh7_base),
        }
    }

    pub const fn without_pmh7(os: EcPorts, auxiliary_base: u16) -> Self {
        assert!(auxiliary_base <= u16::MAX - (Self::AUXILIARY_SIZE - 1));
        Self {
            os,
            auxiliary_base: IoAddr::new(auxiliary_base),
            pmh7_base: None,
        }
    }

    /// Unwraps the PMH7 base port for boards that declare one.
    pub const fn pmh7(self) -> IoAddr<Io8> {
        IoAddr::new(
            self.pmh7_base
                .expect("H8Resources configured without PMH7")
                .get(),
        )
    }

    #[inline]
    pub const fn smm(self) -> EcPorts {
        EcPorts::new(self.auxiliary_base.raw(), self.auxiliary_base.raw() + 4)
    }

    pub const fn gravity(self) -> EcPorts {
        EcPorts::new(self.auxiliary_base.raw() + 2, self.auxiliary_base.raw() + 6)
    }

    pub const fn battery_base(self) -> u16 {
        self.auxiliary_base.raw() + 0x10
    }
}

/// EC threshold register layouts used by different ThinkPad generations.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum H8BatteryThresholdBackend {
    /// Independent start/stop bytes at 0xb0..0xb3 (later ThinkPads).
    RegistersB0,
    /// Shared start/stop selector at 0x03 bit 2 and battery bytes 0x24/0x25.
    /// `bit7` matches coreboot H8_BAT_THRESHOLDS_BIT7: true uses raw values,
    /// false sets bit 7 on writes and masks it on reads (including X200).
    Registers24 { bit7: bool },
}

/// The meaning of the EC queries that changed between ThinkPad generations.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum H8Queries {
    /// The default H8 query map (T60 through Haswell/T560, except X1 Carbon
    /// Gen 1).
    Classic,
    /// [`Self::Classic`], but 0x11 is ignored and 0x12 reports Fn-F2 instead
    /// of Fn-F3 (coreboot `EC_LENOVO_H8_ALT_FN_F2F3_LAYOUT`, set only on
    /// `x1_carbon_gen1`).
    AltFnF2F3,
    /// ThinkPads with USB-C, from the T470s and T480 on: 0x4f is a USB-C
    /// (UCSI) event and not a hot battery, 0x2f reports a new full charge
    /// capacity, Fn-F9 to Fn-F12 send the extended events, and the other
    /// legacy hotkey, tablet and dock queries are gone.
    UsbC,
}

/// When the OS resets the EC's fan state on an idle machine, in degrees
/// Celsius of thermal zone 0. Both values depend on the thermal table in the
/// board's EC firmware: `stop_below` is under the temperature at which that
/// table switches its lowest fan level off, `rearm_at` under the one at which
/// it switches that level on.
#[derive(Debug, Clone, Copy)]
pub struct H8IdleFan {
    pub(crate) stop_below: u8,
    pub(crate) rearm_at: u8,
}

impl H8IdleFan {
    #[must_use]
    pub const fn new(stop_below: u8, rearm_at: u8) -> Self {
        assert!(0 < stop_below && stop_below < rearm_at);
        Self {
            stop_below,
            rearm_at,
        }
    }
}

/// Board-declared H8 registers, capabilities and ACPI knobs (coreboot
/// `chip.h` + Kconfig selections).
#[derive(Debug, Clone, Copy)]
pub struct H8Config {
    pub resources: H8Resources,
    /// devicetree `config0`..`config3`. [`H8::enable`] always adds the SMM
    /// window and thermal management to CONFIG0, and the board's lights
    /// ([`Self::illumination`]) to CONFIG1.
    pub config: [u8; 4],
    /// devicetree `beepmask0`/`beepmask1`.
    pub beep_masks: [u8; 2],
    /// devicetree `event0_enable`..`eventf_enable`.
    pub event_masks: [u8; EVENT_ENABLE_REGISTERS],
    /// `has_power_management_beeps`: the user's beeper options apply over
    /// [`Self::beep_masks`].
    pub has_power_management_beeps: bool,
    /// devicetree `bdc_gpio_lvl`: what the board's Bluetooth-detect GPIO
    /// reads with the daughter card fitted. `None`: the board cannot detect
    /// the card and it is assumed (no `H8_HAS_BDC_GPIO_DETECTION`).
    pub bdc_gpio_level: Option<PinState>,
    /// EC query GPE used for `Name(_GPE)` (X61: 0x12).
    pub ec_gpe: u8,
    /// The GPE the EC's `-EC_WAKE` line raises, for `LID_` and `SLPB`'s
    /// `_PRW` (ICH7/8/9 ThinkPads: 0x18, GPI 8; X201 and X220: 0x1d, GPI 13).
    pub wake_gpe: u8,
    pub has_bluetooth: bool,
    pub has_wwan: bool,
    pub has_uwb: bool,
    /// Physical hardware wireless kill switch wired to EC `GSTS` (`HKEY.WLSW`).
    /// Legacy ThinkPads have a slider switch; modern models like T480 do not.
    pub has_radio_switch: bool,
    pub has_thinklight: bool,
    pub has_keyboard_backlight: bool,
    /// Red "i-dot" logo LED on the display lid.
    pub has_led_logo: bool,
    /// Fn-lock indicator LED controlled alongside sticky Fn (`H8_HAS_FNLOCK_LED`).
    pub has_fnlock_led: bool,
    /// F1-F12 primary function mode in EC CONFIG9 (`H8_HAS_PRIMARY_FN_KEYS`).
    pub has_primary_fn_keys: bool,
    /// Second thermal zone (TMP1), e.g. X61 with discrete dGPU-less models
    /// still select it via `H8_HAS_2ND_THERMAL_ZONE`.
    pub second_thermal_zone: bool,
    /// Report a critically hot sensor (HKEY 0x6022) from the EC's thermal
    /// status levels at 0x88..0x8b. ThinkPads before the X201 keep other data
    /// there.
    pub thermal_status_levels: bool,
    /// `_BIX`/cycle-count support (`H8_HAS_BAT_INFO_EXTENDED`).
    pub bat_info_extended: bool,
    /// Charge-behaviour methods (`H8_HAS_BAT_CHARGE_BEHAVIOUR`).
    pub bat_charge_behaviour: bool,
    /// Charge-threshold methods (`H8_HAS_BAT_THRESHOLDS_IMPL`).
    pub bat_thresholds: bool,
    pub bat_threshold_backend: H8BatteryThresholdBackend,
    /// The EC measures the AC adapter's input power (EC RAM 0xcc/0xcd):
    /// emit the ACPI power meter and `HKEY.PWMC`.
    pub has_power_meter: bool,
    /// Let the OS stop the fan of an idle machine. `None` leaves it running
    /// at the EC's lowest level once it was on.
    pub idle_fan: Option<H8IdleFan>,
    /// What the EC's queries mean on this ThinkPad generation.
    pub queries: H8Queries,
    /// Hotkey hub EISAID ("IBM0068" on all models up to *61; "LEN0068" later).
    pub hkey_eisaid: &'static str,
    /// EISA IDs of the keyboard and the TrackPoint behind the EC's i8042
    /// (coreboot `PS2K_EISAID` and `PS2M_EISAID`).
    pub ps2_eisaids: [&'static str; 2],
    /// Critical temperature in degrees Celsius reported by `\TCRT`
    /// (0 lets the ASL fallback to 127 apply).
    pub critical_temp_celsius: u32,
    /// Passive trip temperature reported by `\TPSV`
    /// (0 lets the ASL fallback to 95 apply).
    pub passive_temp_celsius: u32,
}

impl H8Config {
    /// Minimal capabilities; the board enables its attached devices explicitly.
    #[must_use]
    pub const fn new(
        resources: H8Resources,
        ec_gpe: u8,
        wake_gpe: u8,
        hkey_eisaid: &'static str,
    ) -> Self {
        Self {
            resources,
            config: [0; 4],
            beep_masks: [0; 2],
            event_masks: [0; EVENT_ENABLE_REGISTERS],
            has_power_management_beeps: false,
            bdc_gpio_level: None,
            ec_gpe,
            wake_gpe,
            has_bluetooth: false,
            has_wwan: false,
            has_uwb: false,
            has_radio_switch: true,
            has_thinklight: false,
            has_keyboard_backlight: false,
            has_led_logo: false,
            has_fnlock_led: false,
            has_primary_fn_keys: false,
            second_thermal_zone: false,
            thermal_status_levels: false,
            bat_info_extended: false,
            bat_charge_behaviour: false,
            bat_thresholds: false,
            bat_threshold_backend: H8BatteryThresholdBackend::RegistersB0,
            has_power_meter: false,
            idle_fan: None,
            queries: H8Queries::Classic,
            hkey_eisaid,
            ps2_eisaids: ["PNP0303", "PNP0F13"],
            critical_temp_celsius: 0,
            passive_temp_celsius: 0,
        }
    }

    /// coreboot `h8_has_bdc()`: whether the Bluetooth daughter card is
    /// fitted, from the board's detect pin. A pin that cannot be read means
    /// no card.
    pub fn bdc_installed(&self, pin: &mut impl InputPin) -> bool {
        match self.bdc_gpio_level {
            None => true,
            Some(PinState::High) => pin.is_high().unwrap_or(false),
            Some(PinState::Low) => pin.is_low().unwrap_or(false),
        }
    }

    /// The CONFIG1 illumination the board's lights select, if it has any.
    #[must_use]
    pub const fn illumination(&self) -> Option<H8Illumination> {
        match (self.has_thinklight, self.has_keyboard_backlight) {
            (false, false) => None,
            (true, false) => Some(H8Illumination::Thinklight),
            (false, true) => Some(H8Illumination::Keyboard),
            (true, true) => Some(H8Illumination::Both),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn illumination_preserves_unrelated_config1_bits() {
        assert_eq!(H8Illumination::Thinklight.config1(0x05), 0x09);
        assert_eq!(H8Illumination::Keyboard.config1(0xf3), 0xf7);
        assert_eq!(H8Illumination::None.config1(0x05), 0x0d);
    }

    #[test]
    fn illumination_follows_the_lights_the_board_has() {
        let config = H8Config::new(
            H8Resources::without_pmh7(EcPorts::new(0, 0), 0),
            0,
            0x18,
            "",
        );
        assert!(config.illumination().is_none());
        let thinklight = H8Config {
            has_thinklight: true,
            ..config
        };
        assert!(matches!(
            thinklight.illumination(),
            Some(H8Illumination::Thinklight)
        ));
    }

    #[test]
    fn bluetooth_card_detection_follows_the_devicetree_level() {
        use crate::test_pin::Pin;
        let assumed = H8Config::new(
            H8Resources::without_pmh7(EcPorts::new(0, 0), 0),
            0,
            0x18,
            "",
        );
        assert!(assumed.bdc_installed(&mut Pin(Err(()))));
        let active_low = H8Config {
            bdc_gpio_level: Some(PinState::Low),
            ..assumed
        };
        assert!(active_low.bdc_installed(&mut Pin(Ok(false))));
        assert!(!active_low.bdc_installed(&mut Pin(Ok(true))));
        assert!(!active_low.bdc_installed(&mut Pin(Err(()))));
    }

    #[test]
    fn invalid_volume_and_sound_commands_do_not_touch_the_channel() {
        // Undecoded ports must never be accessed for an invalid command.
        let h8 = H8::new(Ec::new(EcPorts::new(0, 0)));
        for volume in [0x0f, 0x10, 0x4f, 0x80, 0xff] {
            assert!(!h8.volume(volume));
        }
        assert!(!h8.beep(18));
        assert!(!h8.beep(u8::MAX));
    }

    #[test]
    fn oem_string_matches_coreboot_padding() {
        let string = EcOemString::new(*b"7MHT24WW", 1, 101).unwrap();
        assert_eq!(
            string.as_str(),
            "IBM ThinkPad Embedded Controller -[7MHT24WW-1.101   ]-"
        );
        assert!(EcOemString::new(*b"7MHT 4WW", 1, 1).is_none());
        assert!(EcOemString::new([0xff; 8], 1, 1).is_none());
    }
}
