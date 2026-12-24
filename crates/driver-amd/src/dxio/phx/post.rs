// SPDX-License-Identifier: MIT OR Apache-2.0
//! MPIO after the final ASK transfer. Keep the training mailbox, including
//! its poison state, but release the host-side ASK and ancillary lists.
use super::{Binding, strap};
use crate::dxio::mpio::mailbox::{Error, Mailbox, msg};
use crate::dxio::mpio::session::Strap;
use crate::smn::SmnAccess;
use fstart_core::services::Timer;
use tock_registers::register_bitfields;

register_bitfields![u32,
    /// PCIE_S0I3_EP (0x25), arguments 1..5, 32 bits each.
    Endpoint [
        VALID OFFSET(0) NUMBITS(1) [],
        PMCSR OFFSET(8) NUMBITS(8) [],
        FUNCTION OFFSET(16) NUMBITS(3) [],
        PORT OFFSET(24) NUMBITS(6) [],
        WRAPPER OFFSET(30) NUMBITS(2) []
    ]
];

/// Maximum number of GPIO reset records MPIO accepts (`EP1..EP3`).
const MAX_RESET_RECORDS: usize = 3;

/// Up to three valid FCH reset pads handed to MPIO for S0i3 exit (`EP1..EP3`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct S0i3Resets(&'static [crate::fch::gpio::Perst]);

impl S0i3Resets {
    /// Validate that at most [`MAX_RESET_RECORDS`] valid reset pads are
    /// provided; panics if violated (checked at compile time when assigned
    /// to a `const` item).
    pub const fn new(pads: &'static [crate::fch::gpio::Perst]) -> Self {
        assert!(pads.len() <= MAX_RESET_RECORDS);
        let mut i = 0;
        while i < pads.len() {
            assert!(pads[i].is_valid());
            i += 1;
        }
        Self(pads)
    }

    pub const fn as_slice(self) -> &'static [crate::fch::gpio::Perst] {
        self.0
    }
}

pub struct NvmeEndpoint<'a> {
    pub port: &'a Binding,
    pub function: u8,
    pub pmcsr: u8,
}

pub struct Post<A> {
    pub(super) smn: A,
    pub(super) mailbox: Mailbox,
}

impl<A: SmnAccess> Post<A> {
    async fn send(
        &mut self,
        command: u16,
        words: [u32; 6],
        timer: &dyn Timer,
    ) -> Result<(), Error> {
        // SAFETY: the training session returned the ASKs. The commands in
        // this module only carry inline data, never pointers to DMA buffers.
        unsafe {
            self.mailbox
                .request(&self.smn, command, words, timer)
                .await?;
        }
        Ok(())
    }

    pub(super) async fn reset_policy(&mut self, resets: S0i3Resets, timer: &dyn Timer) {
        use crate::fch::gpio::Control;
        // Up to MAX_RESET_RECORDS (EP1..EP3): record, enable, pad control,
        // deasserted and asserted values.
        for (index, pad) in resets.as_slice().iter().enumerate() {
            let common = Control::PIN::SET
                + Control::DELIVERY_ENABLE::SET
                + Control::DRIVE_STRENGTH.val(pad.drive_strength.into());
            let released = (common + Control::OUTPUT::SET + Control::OUTPUT_ENABLE::SET).value;
            let asserted = (common + Control::PULL_DOWN::SET).value;
            let record = index as u32 + 1;
            let words = [record, 1, pad.pin.smn(), released, asserted, 0];
            if let Err(error) = self.send(msg::RESET_POLICY, words, timer).await {
                fstart_log::warn!("MPIO: reset policy {} failed", record);
                if !matches!(error, Error::Rejected(_)) {
                    return;
                }
            }
        }
        for core in 0..super::WRAPPERS.len() as u8 {
            let tph = Strap::INSTANCE.val(core.into()) + Strap::INDEX.val(strap::TPH.into());
            let words = [tph.value, 1, 0, 0, 0, 0];
            if let Err(error) = self.send(msg::WRITE_STRAP, words, timer).await {
                fstart_log::warn!("MPIO: TPH strap core {} failed", core);
                if !matches!(error, Error::Rejected(_)) {
                    return;
                }
            }
        }
    }

    /// Exclude PCIe links (by lower physical lane) from MPIO's S0i3 resume
    /// retraining (`0x24`, action `3`), as the vendor firmware does for the
    /// ports a board lists for Modern Standby.
    pub async fn s0i3_skip_retrain(
        &mut self,
        start_lanes: impl Iterator<Item = u8>,
        timer: &dyn Timer,
    ) {
        const SKIP_S0I3_RETRAIN: u32 = 3;
        for lane in start_lanes {
            let words = [u32::from(lane), SKIP_S0I3_RETRAIN, 0, 0, 0, 0];
            if let Err(error) = self.send(msg::S0I3_LINK_POLICY, words, timer).await {
                fstart_log::warn!("MPIO: S0i3 link policy lane {} failed", lane);
                if !matches!(error, Error::Rejected(_)) {
                    return;
                }
            }
        }
    }

    /// Enable NBIF trapping before registering the directly attached NVMe
    /// functions whose PMCSR the firmware must restore on S0i3 exit.
    pub async fn s0i3<'a>(
        &mut self,
        endpoints: impl Iterator<Item = NvmeEndpoint<'a>>,
        timer: &dyn Timer,
    ) -> Result<(), Error> {
        self.send(msg::CONFIG0_NBIF_TRAP, [0; 6], timer).await?;
        let mut batch = [0; 6];
        for NvmeEndpoint {
            port,
            function,
            pmcsr,
        } in endpoints
        {
            batch[0] += 1;
            batch[batch[0] as usize] = (Endpoint::VALID::SET
                + Endpoint::WRAPPER.val(port.engine.wrapper.into())
                + Endpoint::PORT.val(port.local.into())
                + Endpoint::FUNCTION.val(function.into())
                + Endpoint::PMCSR.val(pmcsr.into()))
            .value;
            if batch[0] == 5 {
                self.send(msg::PCIE_S0I3_EP, batch, timer).await?;
                batch = [0; 6];
            }
        }
        if batch[0] != 0 {
            self.send(msg::PCIE_S0I3_EP, batch, timer).await?;
        }
        Ok(())
    }

    pub async fn enable_clock_gating(&mut self, timer: &dyn Timer) -> Result<(), Error> {
        self.mailbox
            .enable_clock_gating(&self.smn, [0; 3], timer)
            .await
    }
}
