//! Huashan USB: the x86 side asks the SMU to program its xHCI controllers.
//! Each socket's list goes to that socket's SMU.

use crate::fch::Huashan;
pub use crate::fch::sandstone::usb::Phy2;
use crate::fch::{FchHw, hide_nbif_function};
use crate::nbio::nbif::func_strap0;
use crate::smu::{Error as SmuError, SmuMessages};
use crate::window::{Window, update};
use tock_registers::{
    interfaces::{Readable, Writeable},
    register_bitfields,
};

/// SMU V11 messages (`smu::v11::msg`).
const USB_CONFIG_UPDATE: u32 = 0x13;
const USB_INIT_DONE: u32 = 0x0A;
const USB_S3_RESUME_DONE: u32 = 0x15;

pub(super) fn config_update(
    smu: &(impl SmuMessages + ?Sized),
    reg: u32,
    mask: u32,
    data: u32,
    group: u32,
) -> Result<(), SmuError> {
    smu.send(USB_CONFIG_UPDATE, &mut [reg, mask, data, group, 0, 0])
}

/// Force Gen1 in the container and then in each port's speed register.
/// SP3 uses two ports per container; the client uses four.
pub(super) fn program_gen1(
    smu: &(impl SmuMessages + ?Sized),
    control: u32,
    port_base: u32,
    port_count: u32,
    force: u8,
) -> Result<(), SmuError> {
    config_update(
        smu,
        control,
        ((1 << port_count) - 1) << 16,
        u32::from(force) << 16,
        GROUP_CONTAINER,
    )?;
    for port in 0..port_count {
        let data = if force & (1 << port) != 0 {
            PORT_GEN1_BIT
        } else {
            0
        };
        config_update(
            smu,
            port_base + port * PORT_GEN1_STRIDE,
            PORT_GEN1_BIT,
            data,
            GROUP_CONTROLLER,
        )?;
    }
    Ok(())
}

pub(super) fn finish(smu: &(impl SmuMessages + ?Sized), resume: bool) -> Result<(), SmuError> {
    let done = if resume {
        USB_S3_RESUME_DONE
    } else {
        USB_INIT_DONE
    };
    smu.send(done, &mut [0; 6])
}

/// The two xHCI functions: NBIF1 device 0 function 3 of quadrants 0 and 1
/// (`1053_4600h`, `1063_4600h`; FCH_SP3 §3.1), hidden before the SMU
/// programs the controllers.
const XHCI_STRAPS: [u32; 2] = [
    0x1050_0000 + func_strap0(0, 3),
    0x1060_0000 + func_strap0(0, 3),
];
/// USB0/USB1 over-current pin maps (DeviceRemovable/OC map registers).
pub(super) const OC_MAP: [u32; 2] = [0x16D8_0120, 0x16F8_0120];
/// USB0/USB1 container port-control registers (`bits [17:16]` = force-Gen1).
pub(super) const PORT_CONTROL: [u32; 2] = [0x16D8_0130, 0x16F8_0130];
const PORT_CONTROL_FORCE_GEN1_MASK: u32 = 0x3_0000;
/// USB0/USB1 controller port-speed registers (`+0x80` per port, `bit 10` = force-Gen1).
pub(super) const PORT_GEN1_BASE: [u32; 2] = [0x16C0_D024, 0x16E0_D024];
const PORT_GEN1_STRIDE: u32 = 0x80;
const PORT_GEN1_BIT: u32 = 1 << 10;
/// USB 2.0 PHY parameter register bases for the four ports (controller 0
/// ports 0–1, controller 1 ports 2–3).
///
/// Verified from `FchHuashanPei` (`01.te`): Rome (`0x3195`/`0x3276`) uses
/// `0x16F1_C800`/`CC00` for controller 1, while Milan (`0x3266`/`0x334b`)
/// uses `0x16F1_C000`/`C400`.
const fn usb2_phy_bases(version: Huashan) -> [u32; 4] {
    match version {
        Huashan::Gn => [0x16D1_C000, 0x16D1_C400, 0x16F1_C000, 0x16F1_C400],
        _ => [0x16D1_C000, 0x16D1_C400, 0x16F1_C800, 0x16F1_CC00],
    }
}
const USB2_PHY_PARAM0_MASK: u32 = 0xF3BF_7007;
const USB2_PHY_PARAM1_MASK: u32 = 0x0000_000F;
pub(super) const GROUP_CONTAINER: u32 = 0x0100_0001;
pub(super) const GROUP_CONTROLLER: u32 = 0x0100_0003;

/// Error returned by [`reset`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    /// A [`Phy2`] coefficient in [`UsbPolicy::usb2_phy`] is out of range.
    InvalidPhy,
    /// The SMU rejected or timed out on a mailbox command.
    Smu(SmuError),
}

impl From<SmuError> for Error {
    fn from(err: SmuError) -> Self {
        Self::Smu(err)
    }
}

/// Four logical USB 3.1 ports. SP3 splits the bitmap into two ports per
/// controller; the client puts all four on xHCI0.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Usb3Ports(u8);

impl Usb3Ports {
    pub const NONE: Self = Self(0);
    pub const ALL: Self = Self(0x0f);

    /// Construct from a 4-bit mask; returns `None` if any bit above bit 3 is set.
    pub const fn from_mask(mask: u8) -> Option<Self> {
        if mask <= 0x0f { Some(Self(mask)) } else { None }
    }

    pub(super) const fn mask(self) -> u8 {
        self.0
    }

    pub(crate) const fn controller_bits(self, controller: usize) -> u8 {
        (self.0 >> (controller * 2)) & 0x3
    }

    pub(crate) const fn port_enabled(self, controller: usize, port: usize) -> bool {
        (self.controller_bits(controller) & (1 << port)) != 0
    }
}

/// Board USB policy.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UsbPolicy {
    /// Over-current maps written to USB0/USB1 `0x120` (mask FFFFh).
    pub oc_map: [u32; 2],
    /// Optional per-port USB 2.0 PHY tuning (`FchHSUsbOemUsb20PhyConfigure`).
    pub usb2_phy: Option<[Phy2; 4]>,
    /// Optional USB 3.1 port force-Gen1 override (`FchHSUsbPortForceGen1`).
    /// On Milan (`Huashan::Gn`), overrides the existing force-Gen1 rows in
    /// `USB_CONFIG_MILAN`; on Rome (`Huashan::Ssp`), appends them before
    /// `UsbInitDone`/`S3ResumeDone`.
    pub force_gen1: Option<Usb3Ports>,
    /// Optional disable masks for the high and low port count fields.
    pub container_counts: Option<ContainerCounts>,
}

impl UsbPolicy {
    /// Donor defaults per generation and socket (FCH_SP3 §3.1, §4.2, §8).
    pub const fn default_for(version: Huashan, socket: u8) -> Self {
        let oc_map = match (version, socket) {
            (Huashan::Ssp, 0) => [0xFFFF, 0x3232],
            (Huashan::Ssp, _) => [0x1010, 0x3F3F],
            _ => [0xFFFF, 0xFFFF],
        };
        Self {
            oc_map,
            usb2_phy: None,
            force_gen1: None,
            container_counts: None,
        }
    }
}

register_bitfields![u32,
    /// USB container +130h, port control (32 bits).
    PortControl [
        USB2_COUNT OFFSET(0) NUMBITS(4) [],
        USB3_COUNT OFFSET(4) NUMBITS(4) [],
        POLICY OFFSET(8) NUMBITS(8) []
    ]
];

/// Two disable masks, each with a pair of bits per controller.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ContainerCounts {
    pub disabled_usb3: Usb3Ports,
    pub disabled_usb2: Usb3Ports,
}

/// The late container write carries forward only byte 1 (including OC
/// polarity), not the earlier SMU force-Gen1 request in bits 17:16.
pub fn env(hw: &impl FchHw, policy: &UsbPolicy) {
    if let Some(counts) = policy.container_counts {
        let smn = hw.smn_window();
        for (c, address) in PORT_CONTROL.into_iter().enumerate() {
            let enabled = |mask: Usb3Ports| 2 - mask.controller_bits(c).count_ones();
            let reg = smn.reg::<u32, PortControl::Register>(address);
            let value = reg.get();
            if value != u32::MAX {
                reg.write(
                    PortControl::POLICY.val((value >> 8) & 0xff)
                        + PortControl::USB2_COUNT.val(enabled(counts.disabled_usb2))
                        + PortControl::USB3_COUNT.val(enabled(counts.disabled_usb3)),
                );
            }
        }
    }
}

fn requests(version: Huashan) -> &'static [(u32, u32, u32, u32)] {
    match version {
        Huashan::Ssp => crate::fch::tables::USB_CONFIG_ROME,
        Huashan::Gn => crate::fch::tables::USB_CONFIG_MILAN,
    }
}

fn override_force_gen1(reg: u32, mask: u32, ports: Usb3Ports) -> Option<u32> {
    if mask == PORT_CONTROL_FORCE_GEN1_MASK
        && let Some(c) = PORT_CONTROL.iter().position(|&r| r == reg)
    {
        return Some(u32::from(ports.controller_bits(c)) << 16);
    }
    if mask == PORT_GEN1_BIT {
        for (c, &base) in PORT_GEN1_BASE.iter().enumerate() {
            for port in 0..2 {
                if reg == base + (port as u32) * PORT_GEN1_STRIDE {
                    return Some(if ports.port_enabled(c, port) {
                        PORT_GEN1_BIT
                    } else {
                        0
                    });
                }
            }
        }
    }
    None
}

/// PEI af48 on one socket. `smu` is that socket's SMU; `resume` selects
/// S3ResumeDone instead of UsbInitDone. Socket 1 additionally sets
/// `16D8014C[31]` first (FCH_SP3 §4.2).
pub fn reset<H: FchHw, S: SmuMessages + ?Sized>(
    hw: &H,
    version: Huashan,
    socket: u8,
    smu: &S,
    policy: &UsbPolicy,
    resume: bool,
) -> Result<(), Error> {
    let requests = requests(version);
    if let Some(phys) = policy.usb2_phy
        && !phys.iter().all(|p| p.valid())
    {
        return Err(Error::InvalidPhy);
    }
    let smn = hw.smn_window();
    if socket != 0 {
        update::<u32, _>(&smn, 0x16D8_014C, 0, 1 << 31);
    }
    XHCI_STRAPS
        .iter()
        .for_each(|&r| hide_nbif_function(&smn, r));
    let mut table_had_force_gen1 = false;
    requests.iter().try_for_each(|&(reg, mask, data, group)| {
        let data = if let Some(i) = OC_MAP.iter().position(|&r| r == reg) {
            policy.oc_map[i]
        } else if let Some(override_data) = policy
            .force_gen1
            .and_then(|ports| override_force_gen1(reg, mask, ports))
        {
            table_had_force_gen1 = true;
            override_data
        } else {
            data
        };
        config_update(smu, reg, mask, data, group)
    })?;
    if let Some(phys) = policy.usb2_phy {
        usb2_phy_bases(version)
            .into_iter()
            .zip(phys)
            .try_for_each(|(base, tune)| {
                smu.send(
                    USB_CONFIG_UPDATE,
                    &mut [
                        base,
                        USB2_PHY_PARAM0_MASK,
                        tune.bits(),
                        GROUP_CONTAINER,
                        0,
                        0,
                    ],
                )?;
                smu.send(
                    USB_CONFIG_UPDATE,
                    &mut [
                        base + 4,
                        USB2_PHY_PARAM1_MASK,
                        tune.crossing(),
                        GROUP_CONTAINER,
                        0,
                        0,
                    ],
                )
            })?;
    }
    if let Some(ports) = policy.force_gen1
        && !table_had_force_gen1
    {
        for c in 0..2 {
            program_gen1(
                smu,
                PORT_CONTROL[c],
                PORT_GEN1_BASE[c],
                2,
                ports.controller_bits(c),
            )?;
        }
    }
    finish(smu, resume)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fch::model::{Smu, fch, smn};

    #[test]
    fn container_counts_split_masks_by_controller() {
        let hw = fch();
        let mut policy = UsbPolicy::default_for(Huashan::Ssp, 0);
        policy.container_counts = Some(ContainerCounts {
            disabled_usb3: Usb3Ports(0b1100),
            disabled_usb2: Usb3Ports(0b0001),
        });
        hw.pci.0.borrow_mut().smn.insert((0, 0x16d8_0130), 0x30100);
        env(&hw, &policy);
        assert_eq!(smn(&hw.pci, 0, 0x16d8_0130), 0x121);
        assert_eq!(smn(&hw.pci, 0, 0x16f8_0130), 0x02);
    }

    #[test]
    fn rome_socket1_list() {
        let hw = fch();
        let smu = Smu::default();
        reset(
            &hw,
            Huashan::Ssp,
            1,
            &smu,
            &UsbPolicy::default_for(Huashan::Ssp, 1),
            false,
        )
        .unwrap();
        let sent = smu.0.borrow();
        assert_eq!(sent.len(), 11);
        // FCH_SP3 §4.2: socket-1 OC maps 1010/3F3F, then UsbInitDone.
        assert_eq!(sent[2].1[..4], [0x16d8_0120, 0xffff, 0x1010, 0x0100_0001]);
        assert_eq!(sent[3].1[2], 0x3f3f);
        assert_eq!(sent[10].0, 0x0a);
        assert_eq!(smn(&hw.pci, 0, 0x16d8_014c), 1 << 31);
    }

    #[test]
    fn milan_s3_resume() {
        let hw = fch();
        let smu = Smu::default();
        reset(
            &hw,
            Huashan::Gn,
            0,
            &smu,
            &UsbPolicy::default_for(Huashan::Gn, 0),
            true,
        )
        .unwrap();
        let ids = smu.ids();
        assert_eq!(ids.len(), 19);
        assert_eq!(*ids.last().unwrap(), 0x15);
        assert_eq!(smn(&hw.pci, 0, 0x16d8_014c), 0);
    }

    #[test]
    fn invalid_phy_rejected_before_smu_writes() {
        let hw = fch();
        let smu = Smu::default();
        let bad = Phy2 {
            com_pds: 8,
            ..Phy2::DEFAULT
        };
        let policy = UsbPolicy {
            usb2_phy: Some([bad; 4]),
            ..UsbPolicy::default_for(Huashan::Ssp, 0)
        };
        assert_eq!(
            reset(&hw, Huashan::Ssp, 0, &smu, &policy, false),
            Err(Error::InvalidPhy)
        );
        assert!(smu.0.borrow().is_empty());
    }

    #[test]
    fn milan_force_gen1_overrides_in_place() {
        let hw = fch();
        let smu = Smu::default();
        let policy = UsbPolicy {
            force_gen1: Usb3Ports::from_mask(0b0101),
            ..UsbPolicy::default_for(Huashan::Gn, 0)
        };
        reset(&hw, Huashan::Gn, 0, &smu, &policy, false).unwrap();
        let sent = smu.0.borrow();
        // Same 19 messages, no duplicates.
        assert_eq!(sent.len(), 19);
        assert_eq!(
            sent[12].1[..4],
            [0x16d8_0130, 0x3_0000, 0x1_0000, 0x0100_0001]
        );
        assert_eq!(sent[13].1[..4], [0x16c0_d024, 0x400, 0x400, 0x0100_0003]);
        assert_eq!(sent[14].1[..4], [0x16c0_d0a4, 0x400, 0x0, 0x0100_0003]);
        assert_eq!(
            sent[15].1[..4],
            [0x16f8_0130, 0x3_0000, 0x1_0000, 0x0100_0001]
        );
        assert_eq!(sent[16].1[..4], [0x16e0_d024, 0x400, 0x400, 0x0100_0003]);
        assert_eq!(sent[17].1[..4], [0x16e0_d0a4, 0x400, 0x0, 0x0100_0003]);
    }

    #[test]
    fn usb2_phy_controller1_base_differs_between_rome_and_milan() {
        let hw = fch();
        let rome_smu = Smu::default();
        let rome_policy = UsbPolicy {
            usb2_phy: Some([Phy2::DEFAULT; 4]),
            ..UsbPolicy::default_for(Huashan::Ssp, 0)
        };
        reset(&hw, Huashan::Ssp, 0, &rome_smu, &rome_policy, false).unwrap();
        let rome_sent = rome_smu.0.borrow();
        assert_eq!(rome_sent[14].1[0], 0x16f1_c800);
        assert_eq!(rome_sent[16].1[0], 0x16f1_cc00);

        let milan_smu = Smu::default();
        let milan_policy = UsbPolicy {
            usb2_phy: Some([Phy2::DEFAULT; 4]),
            ..UsbPolicy::default_for(Huashan::Gn, 0)
        };
        reset(&hw, Huashan::Gn, 0, &milan_smu, &milan_policy, false).unwrap();
        let milan_sent = milan_smu.0.borrow();
        assert_eq!(milan_sent[22].1[0], 0x16f1_c000);
        assert_eq!(milan_sent[24].1[0], 0x16f1_c400);
    }
}
