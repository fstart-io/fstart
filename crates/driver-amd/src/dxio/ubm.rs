// SPDX-License-Identifier: MIT OR Apache-2.0
//! Cold UBM discovery over retained MPIO (S4056 V241 AmdNbioPei
//! Genoa ffce5d9ah and Brh 75d0a2b0h).
//! HFCs are board wiring, DFCs are enumerated devices. Never substitute a
//! guessed bifurcation for a failed enumeration.
use crate::{
    dxio::{
        DmaBuffer,
        mpio::{
            ask::{Kind, LinkSpeed, Port},
            mailbox::{Error as MailboxError, Mailbox, msg},
            session::CacheSync,
        },
    },
    smn::SmnAccess,
};
use core::num::NonZeroU32;
use fstart_core::services::Timer;
use heapless::Vec;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Connector {
    /// Physical start used to place the DFC's board-relative lanes.
    pub first: u8,
    /// Override for boards whose HFC StartLane property differs from the engine.
    pub wire_first: Option<u8>,
    pub width: u8,
    pub slot: u16,
    pub mux: u8,
    pub channel: u8,
}

impl Connector {
    /// V241's packed 12-byte HFC record: UBM, ClearAllInts=1, no GPIO
    /// reset/type override, one mux. Not a host-side AMI descriptor.
    pub fn encode(self) -> Option<[u8; 12]> {
        if !matches!(self.width, 4 | 8 | 16)
            || self.first.checked_add(self.width - 1).is_none()
            || !(0x08..=0x77).contains(&self.mux)
            || self.channel > 3
        {
            return None;
        }
        let [lo, hi] = self.slot.to_le_bytes();
        Some([
            0,
            0,
            0x80,
            self.wire_first.unwrap_or(self.first),
            0xff,
            0xff,
            hi,
            lo,
            self.mux,
            self.channel,
            0,
            0,
        ])
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Endpoint {
    pub port: Port,
    pub hfc: u8,
    pub dfc: u8,
    /// The DFC advertises a backplane PERST# (independent of GPIO reset).
    pub perst: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error<E> {
    Transport(E),
    Reply,
    Overlap,
    Capacity,
}

/// Serialize the full connector list before exposing a DMA pointer.
///
/// # Safety
/// The caller exclusively owns the retained MPIO mailbox. `dma` must remain
/// reserved until reset, including after a failed request. `sync` must
/// publish the written HFC bytes to the retained firmware.
pub async unsafe fn discover<const N: usize>(
    mailbox: &mut Mailbox,
    smn: &impl SmnAccess,
    dma: &DmaBuffer,
    connectors: &[Connector],
    sync: CacheSync,
    timer: &dyn Timer,
    idle_reads: NonZeroU32,
) -> Result<Vec<Endpoint, N>, Error<MailboxError>> {
    if connectors.is_empty() {
        return Ok(Vec::new());
    }
    if connectors.len() > 32 || dma.phys(0) == 0 || dma.phys(0) & 15 != 0 {
        return Err(Error::Capacity);
    }
    for (i, connector) in connectors.iter().copied().enumerate() {
        let record = connector.encode().ok_or(Error::Reply)?;
        if connectors[..i].iter().any(|other| {
            (other.mux, other.channel) == (connector.mux, connector.channel)
                || (u16::from(other.first)
                    < u16::from(connector.first) + u16::from(connector.width)
                    && u16::from(connector.first) < u16::from(other.first) + u16::from(other.width))
        }) {
            return Err(Error::Overlap);
        }
        dma.write(i * record.len(), &record);
    }
    mailbox
        .wait_idle(smn, timer, idle_reads)
        .await
        .map_err(Error::Transport)?;
    // SAFETY: constructor and caller's pinned DMA contract.
    unsafe { sync(dma.as_ptr(), connectors.len() * 12) };
    unsafe {
        mailbox
            .request(
                smn,
                msg::I2C_ENUMERATE,
                [dma.phys(0), connectors.len() as u32, 0, 0, 0, 0],
                timer,
            )
            .await
    }
    .map_err(Error::Transport)?;
    mailbox
        .wait_idle(smn, timer, idle_reads)
        .await
        .map_err(Error::Transport)?;
    endpoints(connectors, async |hfc, dfc| {
        let reply = unsafe {
            mailbox
                .request(
                    smn,
                    msg::I2C_DEVICE,
                    [hfc.into(), dfc.into(), 0, 0, 0, 0],
                    timer,
                )
                .await
        }?;
        mailbox.wait_idle(smn, timer, idle_reads).await?;
        Ok(reply)
    })
    .await
}

/// Read each DFC at most once. The descriptor starts at reply dword 1;
/// reply dword 0 isn't a status or the descriptor's HFC index.
pub async fn endpoints<E, const N: usize>(
    connectors: &[Connector],
    mut query: impl AsyncFnMut(u8, u8) -> Result<[u32; 6], E>,
) -> Result<Vec<Endpoint, N>, Error<E>> {
    let mut out = Vec::new();
    for (index, &connector) in connectors.iter().enumerate() {
        let hfc = u8::try_from(index).map_err(|_| Error::Capacity)?;
        connector.encode().ok_or(Error::Reply)?;
        let mut count = 1;
        let mut dfc = 0;
        let mut lanes = 0u32;
        while dfc < count {
            let reply = query(hfc, dfc).await.map_err(Error::Transport)?;
            let [id, event, count_lo, count_hi] = reply[1].to_le_bytes();
            let reported = u16::from_le_bytes([count_lo, count_hi]);
            if id != hfc || reported > 16 || (dfc != 0 && reported != u16::from(count)) {
                return Err(Error::Reply);
            }
            count = reported as u8;
            if count == 0 {
                break;
            }
            let [first, width, speed, flags] = reply[2].to_le_bytes();
            let kind = flags & 7;
            // Cold boot only: absent connectors need no ASK. In particular
            // an empty DFC isn't a trained PCIe link or an assumed SATA port.
            if event == 2 && kind == 7 {
                dfc += 1;
                continue;
            }
            if event != 1
                || !matches!(kind, 4 | 5)
                || !matches!(width, 1 | 2 | 4 | 8 | 16)
                || first
                    .checked_add(width)
                    .is_none_or(|end| end > connector.width)
            {
                return Err(Error::Reply);
            }
            let mask = ((1u32 << width) - 1) << first;
            if lanes & mask != 0 {
                return Err(Error::Overlap);
            }
            lanes |= mask;
            let start = connector.first + first;
            let (port, perst) = if kind == 5 {
                let max_speed = match speed {
                    1 => LinkSpeed::Gen1,
                    2 => LinkSpeed::Gen2,
                    3 => LinkSpeed::Gen3,
                    4 => LinkSpeed::Gen4,
                    5 => LinkSpeed::Gen5,
                    0 | 7 => LinkSpeed::Auto,
                    _ => return Err(Error::Reply),
                };
                (
                    Port {
                        max_speed,
                        ..Port::pcie(start, start + (width - 1))
                    },
                    reply[3] & 4 != 0,
                )
            } else {
                // V241 DFC type 4 becomes a SATA engine. The native row
                // producer uses the default SATA channel and leaves PCIe
                // reset, speed, and hotplug fields zero in the ASK.
                (
                    Port {
                        kind: Kind::Sata,
                        gpio_group: 0,
                        ..Port::pcie(start, start + (width - 1))
                    },
                    false,
                )
            };
            out.push(Endpoint {
                port,
                hfc,
                dfc,
                perst,
            })
            .map_err(|_| Error::Capacity)?;
            dfc += 1;
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use fstart_core::task::block_on;
    const HFC: Connector = Connector {
        first: 96,
        wire_first: None,
        width: 8,
        slot: 16,
        mux: 0x70,
        channel: 0,
    };
    fn reply(first: u8, width: u8) -> [u32; 6] {
        [
            0,
            0x0002_0100,
            u32::from_le_bytes([first, width, 4, 5]),
            4,
            0,
            0,
        ]
    }
    #[test]
    fn v241_hfc_and_dfc_records() {
        assert_eq!(
            HFC.encode().unwrap(),
            [0, 0, 128, 96, 255, 255, 0, 16, 112, 0, 0, 0]
        );
        let rows = block_on(endpoints::<(), 8>(&[HFC], async |_, d| Ok(reply(d * 4, 4)))).unwrap();
        assert_eq!(
            (
                rows[0].port.start,
                rows[0].port.end,
                rows[1].port.start,
                rows[1].dfc
            ),
            (96, 99, 100, 1)
        );
        assert!(rows[1].perst);
    }
    #[test]
    fn sata_type_four_reproduces_v241_controller_and_policy() {
        let rows = block_on(endpoints::<(), 8>(&[HFC], async |_, _| {
            Ok([0, 0x0001_0100, u32::from_le_bytes([0, 1, 4, 4]), 4, 0, 0])
        }))
        .unwrap();
        assert_eq!(rows[0].port.kind, Kind::Sata);
        assert!(!rows[0].perst);
        let ask = crate::dxio::mpio::ask::encode(
            crate::dxio::mpio::ask::Mapping {
                root_index: 0,
                wrapper: 0,
                start: 96,
                end: 96,
                reversed: false,
            },
            &rows[0].port,
            0,
        )
        .unwrap();
        assert_eq!(
            &ask.bytes()[..24],
            &[
                0x60, 0, 1, 0x10, 0, 0, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0
            ]
        );
    }

    #[test]
    fn malformed_results_do_not_create_ports() {
        assert_eq!(
            block_on(endpoints::<(), 8>(&[HFC], async |_, _| Ok(reply(0, 4)))),
            Err(Error::Overlap)
        );
        assert_eq!(
            block_on(endpoints::<(), 8>(&[HFC], async |_, _| Ok(reply(6, 4)))),
            Err(Error::Reply)
        );
        assert_eq!(
            block_on(endpoints::<(), 8>(&[HFC], async |_, _| Ok([
                0,
                0x0011_0100,
                0,
                0,
                0,
                0
            ]))),
            Err(Error::Reply)
        );
        assert_eq!(
            block_on(endpoints::<(), 8>(&[HFC], async |_, _| Err(()))),
            Err(Error::Transport(()))
        );
    }
}
