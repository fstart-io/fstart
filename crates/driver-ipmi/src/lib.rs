//! IPMI over the KCS system interface.
//!
//! A command is a future, for a board to overlap with other work or to
//! `fstart_core::task::block_on`. The commands SMM sends are blocking
//! instead, on [`kcs::Kcs::request`]: SMM links no `async fn`.
#![no_std]
#[cfg(feature = "acpi")]
extern crate alloc;

pub mod fru;
pub mod kcs;

use zerocopy::{
    FromBytes, Immutable, IntoBytes, KnownLayout, Unaligned,
    little_endian::{U16, U32},
};

/// IPMI 2.0 as a BCD specification revision (ACPI SPMI, `_SRV`).
pub const SPEC_REVISION_2_0: u16 = 0x0200;

pub const NETFN_CHASSIS: u8 = 0x00;
pub const NETFN_APP: u8 = 0x06;
pub const NETFN_SENSOR_EVENT: u8 = 0x04;
pub const NETFN_STORAGE: u8 = 0x0a;
const GET_CHASSIS_STATUS: u8 = 0x01;
const SET_ACPI_POWER_STATE: u8 = 0x06;
const GET_SELF_TEST: u8 = 0x04;
const SET_WATCHDOG: u8 = 0x24;
const GET_WATCHDOG: u8 = 0x25;
const GET_SYSTEM_GUID: u8 = 0x37;
const GET_FRU_INVENTORY_AREA_INFO: u8 = 0x10;
const READ_FRU_DATA: u8 = 0x11;
const ADD_SEL_ENTRY: u8 = 0x44;
const PLATFORM_EVENT: u8 = 0x02;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    Timeout,
    /// The interface left the expected KCS state; carries the status.
    State(u8),
    /// The response was shorter than its header or the data asked for.
    Short,
    /// A nonzero completion code.
    Completion(u8),
    /// A transaction failed and the interface could not be brought back
    /// to idle ([`kcs::Kcs::abort`]): it is not the OS's to use as it was.
    Stuck,
}

fn stop_os_load_request(data: &[u8]) -> Result<Option<[u8; 6]>, Error> {
    let [
        timer_use,
        action,
        pre_timeout,
        _,
        count_low,
        count_high,
        _,
        _,
    ] = *<&[u8; 8]>::try_from(data.get(..8).ok_or(Error::Short)?).map_err(|_| Error::Short)?;
    // Get bit 6 is Running. Set bit 6 is Don't Stop, so clear it;
    // keep Don't Log and use 3 (BIOS OS-load). Byte 3 is the expiration
    // flag clear mask: use zero to preserve the BMC's diagnostics.
    Ok((timer_use & 0x47 == 0x43).then_some([
        timer_use & 0x87,
        action & 0x77,
        pre_timeout,
        0,
        count_low,
        count_high,
    ]))
}

#[cfg(test)]
#[test]
fn watchdog_cleanup_does_not_stop_other_bmc_timers() {
    let reply = [0xc3, 0x21, 2, 8, 0x10, 0x0e, 4, 0];
    assert_eq!(
        stop_os_load_request(&reply),
        Ok(Some([0x83, 0x21, 2, 0, 0x10, 0x0e]))
    );
    for timer in [0xc1, 0xc2, 0xc4, 0x83] {
        let mut other = reply;
        other[0] = timer;
        assert_eq!(stop_os_load_request(&other), Ok(None));
    }
    assert_eq!(stop_os_load_request(&reply[..7]), Err(Error::Short));
}

/// A standard SEL record (IPMI 2.0 table 32-1); the BMC assigns the ID and
/// the timestamp.
#[derive(Debug, Clone, Copy, IntoBytes, Immutable, KnownLayout)]
#[repr(C, packed)]
pub struct SelRecord {
    pub record_id: U16,
    pub record_type: u8,
    pub timestamp: U32,
    pub generator_id: U16,
    pub event_message_revision: u8,
    pub sensor_type: u8,
    pub sensor_number: u8,
    pub event_dir_type: u8,
    pub event_data: [u8; 3],
}
const _: () = assert!(size_of::<SelRecord>() == 16);

/// OEM non-timestamped SEL record (IPMI 2.0 table 32-3). No SDR sensor or
/// manufacturer ID is implied; the payload format belongs to its producer.
#[derive(Debug, Clone, Copy, IntoBytes, Immutable, KnownLayout)]
#[repr(C, packed)]
pub struct OemSelRecord {
    record_id: U16,
    record_type: u8,
    pub data: [u8; 13],
}

impl OemSelRecord {
    pub const fn new(data: [u8; 13]) -> Self {
        Self {
            record_id: U16::ZERO,
            record_type: 0xe0,
            data,
        }
    }
}
const _: () = assert!(size_of::<OemSelRecord>() == 16);

/// What the BMC wants after AC power returns.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RestorePolicy {
    Off,
    Previous,
    On,
    Unknown,
}

/// Get Chassis Status (IPMI 2.0 28.2): the current power state byte.
#[derive(Debug, Clone, Copy)]
pub struct ChassisStatus {
    pub power_state: u8,
}
impl ChassisStatus {
    /// Power restore policy, bits 6:5.
    pub const fn restore_policy(self) -> RestorePolicy {
        match (self.power_state >> 5) & 3 {
            0 => RestorePolicy::Off,
            1 => RestorePolicy::Previous,
            2 => RestorePolicy::On,
            _ => RestorePolicy::Unknown,
        }
    }
}

/// The `(system, device)` ACPI power states (IPMI 2.0 §20.6) reported for
/// sleep state `sx`, as AMI's BmcAcpi SMM driver reports them for SW SMI
/// `base + sx`: S0/D0, S1/D0, S3/D3, S4/D3, S5/D3; S2 is not reported.
pub const fn sleep_power_states(sx: u8) -> Option<(u8, u8)> {
    match sx {
        0 => Some((0, 0)),
        1 => Some((1, 0)),
        3 => Some((3, 3)),
        4 => Some((4, 3)),
        5 => Some((5, 3)),
        _ => None,
    }
}

/// A board's BMC sleep-state notification (AMI BmcAcpi's SW SMIs): the
/// DSDT writes `sw_smi_base + Sx` to the SMI command port before sleeping
/// and `sw_smi_base` at boot and wake ([`Self::aml`]), and the SMM handler
/// [`Self::report`]s it with Set ACPI Power State over the KCS interface.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(C)]
pub struct SleepNotify {
    pub kcs_port: u16,
    pub kcs_spacing: u8,
    pub sw_smi_base: u8,
}

/// The KCS budget of [`SleepNotify::report`] ([`kcs::Kcs::with_poll_budget`]):
/// 20 ms.
pub const SMM_POLL_BUDGET: u32 = 2000;

impl SleepNotify {
    /// The `(system, device)` states SW SMI `command` reports, if it is a
    /// sleep-state notification.
    pub const fn states(&self, command: u8) -> Option<(u8, u8)> {
        match command.checked_sub(self.sw_smi_base) {
            Some(sx) => sleep_power_states(sx),
            None => None,
        }
    }

    /// Report SW SMI `command`, if it is a notification. The OS shares the
    /// interface: only an idle one is used, and for at most
    /// [`SMM_POLL_BUDGET`], rather than corrupting the OS's transaction or
    /// holding every CPU in SMM. A KCS error is dropped: the sleep goes on
    /// either way.
    ///
    /// # Safety
    /// The KCS ports are the board's, and the caller owns the CPUs (SMM).
    pub unsafe fn report<D: fstart_core::services::Timer>(&self, command: u8, delay: D) {
        if self.states(command).is_some() {
            // SAFETY: the caller's.
            let kcs = unsafe { kcs::Kcs::new(self.kcs_port, self.kcs_spacing.into(), delay) };
            let _ = self.report_on(kcs, command);
        }
    }

    /// [`Self::report`] on `kcs`; `None` if nothing was sent.
    pub fn report_on<D, P, S>(
        &self,
        kcs: kcs::Kcs<D, P, S>,
        command: u8,
    ) -> Option<Result<(), Error>>
    where
        D: fstart_core::services::Timer,
        P: tock_registers::interfaces::Readable<T = u8>
            + tock_registers::interfaces::Writeable<T = u8>,
        S: tock_registers::interfaces::Readable<T = u8, R = kcs::Status::Register>
            + tock_registers::interfaces::Writeable<T = u8, R = kcs::Status::Register>,
    {
        let (system, device) = self.states(command)?;
        let mut kcs = kcs.with_poll_budget(SMM_POLL_BUDGET);
        kcs.idle().then(|| kcs.set_acpi_power_state(system, device))
    }

    /// S5 notification for platforms handing ACPI to the OS with SCI
    /// already enabled. No S3/S4 methods or firmware wake state are added.
    #[cfg(feature = "acpi")]
    pub fn s5_aml(&self, smi_cmd: u16) -> alloc::vec::Vec<u8> {
        let command = self.sw_smi_base + 5;
        fstart_acpi::acpi_dsl! {
            Scope("\\") {
                OperationRegion("BSMP", SystemIO, #{word smi_cmd}, 1u8);
                Field("BSMP", ByteAcc, NoLock, Preserve) { BSMC, 8, }
                Method("_PTS", 1, NotSerialized) {
                    If (Arg0 == 5u8) { BSMC = #{byte command}; }
                }
            }
        }
        .into()
    }

    /// The DSDT's side of AMI's BmcAcpi convention, on the chipset's SMI
    /// command port `smi_cmd`: raise `sw_smi_base + Sx` before sleep and
    /// `sw_smi_base` at boot and wake, which [`Self::report`] handles in SMM.
    /// These own the global `\_PTS`, `\_WAK` and `\_SB._INI`: a board that
    /// selects this protocol defines none of them.
    #[cfg(feature = "acpi")]
    pub fn aml(&self, smi_cmd: u16) -> alloc::vec::Vec<u8> {
        let port = u64::from(smi_cmd);
        let base = u64::from(self.sw_smi_base);
        fstart_acpi::acpi_dsl! {
            Scope("\\") {
                OperationRegion("BSMP", SystemIO, #{word port}, 1u8);
                Field("BSMP", ByteAcc, NoLock, Preserve) {
                    BSMC, 8,
                }
                Method("_PTS", 1, NotSerialized) {
                    If (Arg0 != 0u8) {
                        BSMC = Arg0 + #{byte base};
                    }
                }
                Method("_WAK", 1, NotSerialized) {
                    BSMC = #{byte base};
                    Return(Package(0u8, 0u8));
                }
            }
            Scope("\\_SB_") {
                Method("_INI", 0, NotSerialized) {
                    BSMC = #{byte base};
                }
            }
        }
        .into()
    }
}

impl<D, P, S> kcs::Kcs<D, P, S>
where
    D: fstart_core::services::Timer,
    P: tock_registers::interfaces::Readable<T = u8> + tock_registers::interfaces::Writeable<T = u8>,
    S: tock_registers::interfaces::Readable<T = u8, R = kcs::Status::Register>
        + tock_registers::interfaces::Writeable<T = u8, R = kcs::Status::Register>,
{
    /// IPMI Get Self Test Results. Both result bytes are required.
    pub async fn self_test(&mut self) -> Result<[u8; 2], Error> {
        let mut buffer = [0; 8];
        let data = self
            .request_async(NETFN_APP, GET_SELF_TEST, &[], &mut buffer)
            .await?;
        let pair = data.get(..2).ok_or(Error::Short)?;
        Ok([pair[0], pair[1]])
    }

    /// Stop a stale running BIOS OS-load watchdog without replacing the
    /// expiry configuration or touching a watchdog owned by another use.
    /// IPMI Get/Set Watchdog Timer (27.2–27.3).
    pub async fn stop_inherited_os_load_watchdog(&mut self) -> Result<bool, Error> {
        let mut buffer = [0; 12];
        let data = self
            .request_async(NETFN_APP, GET_WATCHDOG, &[], &mut buffer)
            .await?;
        let Some(request) = stop_os_load_request(data)? else {
            return Ok(false);
        };
        self.request_async(NETFN_APP, SET_WATCHDOG, &request, &mut buffer)
            .await?;
        Ok(true)
    }

    pub async fn chassis_status(&mut self) -> Result<ChassisStatus, Error> {
        let mut buffer = [0; 8];
        let data = self
            .request_async(NETFN_CHASSIS, GET_CHASSIS_STATUS, &[], &mut buffer)
            .await?;
        let &power_state = data.first().ok_or(Error::Short)?;
        Ok(ChassisStatus { power_state })
    }

    /// Set ACPI Power State (IPMI 2.0 §20.6): tell the BMC the system and
    /// device power states (bit 7 = set the field). Blocking: for SMM.
    pub fn set_acpi_power_state(&mut self, system: u8, device: u8) -> Result<(), Error> {
        let mut buffer = [0; 8];
        let request = [0x80 | system, 0x80 | device];
        self.request(NETFN_APP, SET_ACPI_POWER_STATE, &request, &mut buffer)
            .map(drop)
    }

    /// Get System GUID (IPMI 2.0 §22.14): the 16 bytes as the BMC sends
    /// them ([`crate::fru::ipmi_guid_to_smbios_uuid`] on their order).
    pub async fn system_guid(&mut self) -> Result<[u8; 16], Error> {
        let mut buffer = [0u8; 24];
        let data = self
            .request_async(NETFN_APP, GET_SYSTEM_GUID, &[], &mut buffer)
            .await?;
        data.get(..16)
            .and_then(|s| s.try_into().ok())
            .ok_or(Error::Short)
    }

    /// Get FRU Inventory Area Info (IPMI 2.0 §34.1): returns `(area_size_bytes,
    /// word_access)`.
    pub async fn fru_inventory_area_info(&mut self, fru_id: u8) -> Result<(u16, bool), Error> {
        #[repr(C)]
        #[derive(Clone, Copy, FromBytes, Immutable, KnownLayout, Unaligned)]
        struct FruAreaInfoResponse {
            area_size: U16,
            flags: u8,
        }
        let mut buffer = [0u8; 8];
        let data = self
            .request_async(
                NETFN_STORAGE,
                GET_FRU_INVENTORY_AREA_INFO,
                &[fru_id],
                &mut buffer,
            )
            .await?;
        let (resp, _) = FruAreaInfoResponse::ref_from_prefix(data).map_err(|_| Error::Short)?;
        Ok((resp.area_size.get(), (resp.flags & 1) != 0))
    }

    /// Read FRU Data (IPMI 2.0 §34.2) starting at byte offset `start` into
    /// `out` in bounded chunks, retrying completion code `0x81` (FRU device
    /// busy). Returns the number of bytes read.
    pub async fn read_fru_range(
        &mut self,
        fru_id: u8,
        start: u16,
        word_access: bool,
        out: &mut [u8],
    ) -> Result<usize, Error> {
        #[repr(C)]
        #[derive(Clone, Copy, IntoBytes, Immutable)]
        struct ReadFruRequest {
            fru_id: u8,
            offset: U16,
            count: u8,
        }
        const CHUNK_BYTES: usize = 16;
        const BUSY_RETRIES: u8 = 3;
        const FRU_BUSY: u8 = 0x81;

        let mut total = out.len();
        if word_access {
            if start & 1 != 0 {
                return Err(Error::Short);
            }
            total &= !1;
        }
        let mut offset = 0usize;
        let mut buffer = [0u8; CHUNK_BYTES + 8];
        while offset < total {
            let chunk = (total - offset).min(CHUNK_BYTES);
            let byte_off = usize::from(start)
                .checked_add(offset)
                .and_then(|v| u16::try_from(v).ok())
                .ok_or(Error::Short)?;
            let (req_off, req_cnt) = if word_access {
                (byte_off / 2, (chunk / 2) as u8)
            } else {
                (byte_off, chunk as u8)
            };
            let req = ReadFruRequest {
                fru_id,
                offset: U16::new(req_off),
                count: req_cnt,
            };
            let mut attempt = 0u8;
            let data = loop {
                match self
                    .request_async(NETFN_STORAGE, READ_FRU_DATA, req.as_bytes(), &mut buffer)
                    .await
                {
                    Err(Error::Completion(FRU_BUSY)) if attempt < BUSY_RETRIES => {
                        attempt += 1;
                    }
                    other => break other?,
                }
            };
            let (&count, payload) = data.split_first().ok_or(Error::Short)?;
            let returned = if word_access {
                usize::from(count) * 2
            } else {
                usize::from(count)
            };
            if returned == 0 || payload.len() < returned {
                return Err(Error::Short);
            }
            let take = returned.min(total - offset);
            out[offset..offset + take].copy_from_slice(&payload[..take]);
            offset += take;
        }
        Ok(offset)
    }

    /// Add a SEL entry; returns the record ID the BMC gave it.
    pub async fn add_sel(&mut self, record: &SelRecord) -> Result<u16, Error> {
        self.add_sel_bytes(record.as_bytes()).await
    }

    /// Platform Event Message (IPMI 2.0 §29.3) of `record`'s event: the
    /// BMC's event receiver logs it in its SEL with its own record ID and
    /// timestamp. From the system interface the request carries the
    /// generator's ID (its low byte) before the event message. BMCs whose
    /// SEL takes no Add SEL Entry (Netflix OpenBMC on the S8040: completion
    /// C1h) take events this way. Blocking: for SMM.
    pub fn platform_event(&mut self, record: &SelRecord) -> Result<(), Error> {
        #[repr(C)]
        #[derive(Clone, Copy, IntoBytes, Immutable)]
        struct PlatformEventRequest {
            generator_id: u8,
            evm_rev: u8,
            sensor_type: u8,
            sensor_number: u8,
            event_dir_type: u8,
            event_data: [u8; 3],
        }
        let mut buffer = [0; 8];
        let request = PlatformEventRequest {
            generator_id: record.generator_id.get() as u8,
            evm_rev: record.event_message_revision,
            sensor_type: record.sensor_type,
            sensor_number: record.sensor_number,
            event_dir_type: record.event_dir_type,
            event_data: record.event_data,
        };
        self.request(
            NETFN_SENSOR_EVENT,
            PLATFORM_EVENT,
            request.as_bytes(),
            &mut buffer,
        )
        .map(drop)
    }

    /// Log `record` in the BMC's SEL as it is: Add SEL Entry, or a Platform
    /// Event Message where the BMC refuses that with a completion code
    /// (the S8040's). OpenBMC's Platform Event keeps only the event data
    /// (S4056: sensor type "reserved", event type 0); its Add SEL Entry
    /// keeps the record.
    /// Panic-free for SMM: the record ID the BMC answers is not parsed.
    pub fn log_event(&mut self, record: &SelRecord) -> Result<(), Error> {
        let mut buffer = [0; 8];
        match self.request(NETFN_STORAGE, ADD_SEL_ENTRY, record.as_bytes(), &mut buffer) {
            Err(Error::Completion(_)) => self.platform_event(record),
            other => other.map(drop),
        }
    }

    /// Add an OEM non-timestamped entry. Unsupported BMCs return a completion
    /// error; the caller decides whether to disable or defer further logging.
    pub async fn add_oem_sel(&mut self, record: &OemSelRecord) -> Result<u16, Error> {
        self.add_sel_bytes(record.as_bytes()).await
    }

    async fn add_sel_bytes(&mut self, record: &[u8]) -> Result<u16, Error> {
        let mut buffer = [0; 8];
        let data = self
            .request_async(NETFN_STORAGE, ADD_SEL_ENTRY, record, &mut buffer)
            .await?;
        let (record_id, _) = U16::ref_from_prefix(data).map_err(|_| Error::Short)?;
        Ok(record_id.get())
    }
}
