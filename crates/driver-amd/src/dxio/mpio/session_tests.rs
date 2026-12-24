use super::*;
use crate::dxio::rs::strap;
use crate::smn::testing::SmnSpace;
use fstart_core::services::timer::ManualTimer;
use fstart_core::task::block_on;
use mailbox::{ARGUMENTS, CONTROL, Control, DOORBELL, DOORBELL_BRH, msg};

// Model-only metadata, never hardware register definitions.
const RAM_LO: u32 = 0xffff0000;
const RAM_HI: u32 = RAM_LO + 4;
const MODE: u32 = RAM_LO + 8;
const COUNT: u32 = RAM_LO + 12;
const PHASE: u32 = RAM_LO + 16;
const COMMANDS: u32 = RAM_LO + 20;
const STRAPS: u32 = RAM_LO + 24;
const ATTRIBUTES_SENT: u32 = RAM_LO + 28;
/// Where mode 1 writes outside the buffers.
const STRAY: u32 = RAM_LO + 32;
#[repr(align(64))]
struct Ram([u8; DMA_SIZE]);

fn firmware(hw: &SmnSpace, address: u32, _: u32) {
    let brh = hw.get(MODE) == 7;
    let doorbell = if brh { DOORBELL_BRH } else { DOORBELL };
    assert_ne!(
        address,
        if brh {
            DOORBELL.address()
        } else {
            DOORBELL_BRH.address()
        }
    );
    if address != doorbell.address() {
        return;
    }
    hw.set(COMMANDS, hw.get(COMMANDS) + 1);
    let command = Control::REQUEST.read(hw.get(CONTROL)) as u16;
    let args = core::array::from_fn::<_, 6, _>(|i| hw.get(ARGUMENTS.offset(i as u32 * 4)));
    if hw.get(MODE) == 4 && command == msg::TRANSFER_ASK {
        return;
    } // unresolved pointer-bearing op
    // Mode 8 takes the low byte of a request ID only.
    match command {
        msg::SETUP_LINK | msg::UPDATE_LINK => assert_ne!(hw.get(MODE), 8),
        4 | 0x22 => assert_eq!(hw.get(MODE), 8),
        _ => {}
    }
    let ram = (u64::from(hw.get(RAM_LO)) | (u64::from(hw.get(RAM_HI)) << 32)) as usize as *mut u8;
    match command {
        msg::GLOBAL_CONFIG => assert_eq!(
            args,
            [if hw.get(MODE) == 6 { 0xc1 } else { 0xc0 }, 0, 0, 0, 0, 0]
        ),
        msg::EXT_ATTRIBUTES => {
            assert_eq!(args, if brh { [0; 6] } else { [0, 0x9000, 7, 0, 0, 0] });
            hw.set(ATTRIBUTES_SENT, 1);
        }
        msg::TRANSFER_ASK => {
            if brh {
                assert_eq!(hw.get(ATTRIBUTES_SENT), 1);
            }
            assert_eq!(
                (args[0], args[1], args[2], args[3], args[5]),
                (0, 0x1000, 3, 0, 0)
            );
            hw.set(COUNT, args[4]);
        }
        msg::SETUP_LINK | 4 => {
            hw.set(PHASE, args[0]);
        }
        msg::GET_ASK => {
            assert_eq!(args, [0, 0x1000, 0, 0, 0, 0]);
            let state: u32 = match hw.get(PHASE) {
                1 => 1,
                6 => 2,
                8 => 4,
                0x30 => 6,
                _ => 0,
            };
            for i in 0..hw.get(COUNT) as usize {
                // SAFETY: the model's live reserved backing region, no
                // asynchronous writer; command completion follows this copy.
                unsafe {
                    core::ptr::copy_nonoverlapping(
                        state.to_le_bytes().as_ptr(),
                        ram.add(i * ASK_BYTES + 0x20),
                        4,
                    );
                }
            }
            if hw.get(MODE) == 1 {
                // SAFETY: as above; `STRAY` is in the window.
                unsafe { ram.add(hw.get(STRAY) as usize).write(0) };
            }
        }
        msg::WRITE_STRAP => {
            // Only between map and configure.
            assert_eq!(hw.get(PHASE), 1);
            assert_eq!(args[2..], [0; 4]);
            if brh {
                let (index, value) =
                    crate::dxio::brh::ports::WRAPPER_STRAPS[hw.get(STRAPS) as usize];
                assert_eq!(args[..2], [0x1_0000 | u32::from(index), value]);
            }
            hw.set(STRAPS, hw.get(STRAPS) + 1);
        }
        msg::UBM_PERST => {
            assert!(brh);
            assert_eq!(hw.get(PHASE), mailbox::phase::PERST);
            assert_eq!(args, [0x0201_0000, 0, 0, 0, 0, 0]);
        }
        msg::STATUS | msg::UPDATE_LINK | 0x22 => {}
        _ => panic!("unexpected request {command:x}"),
    }
    hw.set(
        ARGUMENTS,
        if command == msg::STATUS || (hw.get(MODE) == 3 && command == msg::TRANSFER_ASK) {
            0
        } else {
            1
        },
    );
    hw.set(
        CONTROL,
        if hw.get(MODE) == 5 && command == msg::TRANSFER_ASK {
            0x800000fe
        } else {
            0x80000001
        },
    );
}
fn coherent_model(_: *const u8, len: usize) {
    assert_eq!(len, DMA_SIZE);
}
fn poll() -> Poll {
    Poll {
        reads: NonZeroU32::new(2).unwrap(),
        interval_us: NonZeroU32::new(1).unwrap(),
    }
}
fn setup(ram: *mut u8) -> SmnSpace {
    let mut hw = SmnSpace::default();
    hw.on_write = Some(firmware);
    hw.set(RAM_LO, ram as usize as u32);
    hw.set(RAM_HI, ((ram as usize as u64) >> 32) as u32);
    hw.set(CONTROL, 0x80000000);
    hw
}
/// # Safety
/// `ram` is the [`Ram`] of `hw`. It outlives the session, and only the model
/// and the session access it.
unsafe fn session<F: Family>(
    hw: &SmnSpace,
    ram: *mut u8,
    prepared: Prepared<F>,
) -> Session<impl SmnAccess + '_, F, Fresh> {
    // SAFETY: the caller's; the model is synchronous and coherent.
    unsafe {
        let dma = Dma::new(ram, DMA_SIZE, 0x1000).unwrap();
        let idle_reads = NonZeroU32::new(3).unwrap();
        Session::new(hw.smn(), dma, prepared, coherent_model, poll(), idle_reads).unwrap()
    }
}
fn pcie() -> Config<'static> {
    Config {
        port: Port::pcie(0, 3),
        phy: &[],
        speed: &[],
    }
}
fn sata() -> Config<'static> {
    Config {
        port: Port {
            kind: ask::Kind::Sata,
            ..Port::pcie(92, 95)
        },
        phy: &[],
        speed: &[0x1c07, 0x2107, 0x08002807],
    }
}

#[test]
fn genoa_low_byte_encoding_retains_the_same_phase_and_dma_contract() {
    let mut ram = std::boxed::Box::new(Ram([0; DMA_SIZE]));
    let ptr = ram.0.as_mut_ptr();
    let hw = setup(ptr);
    hw.set(MODE, 8);
    let prepared = Prepared::new(0, &[0], &[pcie()])
        .unwrap()
        .with_encoding(mailbox::Encoding::LowByte);
    // SAFETY: `ram` lives to the end of the test.
    let session = unsafe { session(&hw, ptr, prepared) };
    let timer = ManualTimer::ticking();
    let trained = block_on(async {
        let mapped = session.submit(&timer).await?.map(&timer).await?;
        let reset = mapped.configure(&timer).await?.perst(&timer).await?;
        reset.train(&timer).await
    })
    .unwrap();
    block_on(trained.update(&[Some(0)], &timer)).unwrap();
}

#[test]
fn brh_fixed_port_uses_the_shared_bounded_dma_session() {
    use crate::dxio::brh::Wrapper;
    let mut ram = std::boxed::Box::new(Ram([0; DMA_SIZE]));
    let ptr = ram.0.as_mut_ptr();
    let hw = setup(ptr);
    hw.set(MODE, 7);
    let wrappers = [Wrapper {
        rb: 1,
        id: 0,
        reversed: false,
    }];
    let row = Config {
        port: Port::pcie(96, 96),
        ..pcie()
    };
    let prepared = Prepared::new_brh(0, &wrappers, &[row]).unwrap();
    let timer = ManualTimer::new();
    // SAFETY: `ram` lives to the end of the test.
    let session = unsafe { session(&hw, ptr, prepared) };
    let mapped = block_on(async { session.submit(&timer).await?.map(&timer).await }).unwrap();
    assert_eq!(
        &mapped.asks()[0].bytes()[..4],
        &0x0041_006fu32.to_le_bytes()
    );
    let trained = block_on(async {
        let reset = mapped.configure(&timer).await?.perst(&timer).await?;
        reset.train(&timer).await
    })
    .unwrap();
    block_on(trained.update(&[Some(2)], &timer)).unwrap();
}

#[test]
fn rs_ubm_preparation_sets_the_connector_indices_without_enabling_hotplug() {
    let endpoints = [crate::dxio::ubm::Endpoint {
        port: Port::pcie(96, 99),
        hfc: 3,
        dfc: 2,
        perst: false,
    }];
    let prepared = Prepared::new_with_ubm(&[0], &[pcie()], &endpoints).unwrap();
    assert_eq!(prepared.asks.len(), 2);
    assert_eq!(&prepared.asks[1].bytes()[0x14..0x17], &[3, 2, 0]);
    assert_eq!(prepared.asks[1].bytes()[0x0c] & 0xf0, 0);
    assert!(matches!(
        Prepared::new_with_ubm(&[1], &[pcie()], &endpoints),
        Err(Error::Lanes(_))
    ));
}

#[test]
fn cold_ubm_composes_replied_lanes_with_ask_perst_and_lbid() {
    use crate::dxio::{
        brh::{Wrapper, ports},
        ubm,
    };
    let connector = ubm::Connector {
        first: 96,
        wire_first: None,
        width: 8,
        slot: 16,
        mux: 0x70,
        channel: 0,
    };
    let endpoints = block_on(ubm::endpoints::<(), 4>(&[connector], async |_, _| {
        Ok([0, 0x0001_0100, u32::from_le_bytes([0, 4, 0, 5]), 4, 0, 0])
    }))
    .unwrap();
    let wrappers = [Wrapper {
        rb: 1,
        id: 0,
        reversed: false,
    }];
    let prepared = Prepared::new_brh_with_ubm(&wrappers, &[], &endpoints).unwrap();
    let mut ram = std::boxed::Box::new(Ram([0; DMA_SIZE]));
    let ptr = ram.0.as_mut_ptr();
    let hw = setup(ptr);
    hw.set(MODE, 7);
    let timer = ManualTimer::new();
    // SAFETY: `ram` lives to the end of the test.
    let owner = unsafe { session(&hw, ptr, prepared) };
    let owner = block_on(async { owner.submit(&timer).await?.map(&timer).await }).unwrap();
    let map = ports::bind(&wrappers, &[endpoints[0].port], owner.asks(), &[[0; 17]; 8]).unwrap();
    assert_eq!((map[0].ios, map[0].slot, map[0].devfn), (1, 0, 9));
    let mut bonus = map[0];
    bonus.slot = 9;
    let owner =
        block_on(owner.configure_brh_cores(&[map[0], bonus, map[0]], &[8], &timer)).unwrap();
    assert_eq!(
        hw.get(STRAPS) as usize,
        crate::dxio::brh::ports::WRAPPER_STRAPS.len()
    );
    let owner = block_on(async {
        let owner = owner.configure(&timer).await?.perst(&timer).await?;
        let owner = owner.release_ubm_perst(1, 0, 0, &timer).await?;
        owner.train(&timer).await
    })
    .unwrap();
    assert_eq!(owner.asks()[0].training_state(), ports::TRAINED);
    block_on(owner.update(&[Some(map[0].logical_bridge)], &timer)).unwrap();
}

#[test]
fn explicit_onyx_vetting_policy_changes_only_global_bit_zero() {
    let mut ram = std::boxed::Box::new(Ram([0; DMA_SIZE]));
    let ptr = ram.0.as_mut_ptr();
    let hw = setup(ptr);
    hw.set(MODE, 6);
    let prepared = Prepared::new(0, &[0], &[pcie()])
        .unwrap()
        .with_psp_vetting(false);
    // SAFETY: `ram` lives to the end of the test.
    let session = unsafe { session(&hw, ptr, prepared) };
    block_on(session.submit(&ManualTimer::ticking())).unwrap();
}

#[test]
fn complete_wire_sequence_and_snapshots_without_claiming_hardware_training() {
    let mut ram = std::boxed::Box::new(Ram([0; DMA_SIZE]));
    let ptr = ram.0.as_mut_ptr();
    let hw = setup(ptr);
    let prepared = Prepared::new(0, &[0, 2, 3], &[pcie(), sata()]).unwrap();
    // SAFETY: `ram` lives to the end of the test.
    let session = unsafe { session(&hw, ptr, prepared) };
    let timer = ManualTimer::ticking();
    let mut session = block_on(async { session.submit(&timer).await?.map(&timer).await }).unwrap();
    assert_eq!(session.asks()[0].training_state(), 1);
    for (index, value) in strap::AER {
        session =
            block_on(session.write_strap(strap::instance(2, 1), index, value, &timer)).unwrap();
    }
    assert_eq!(hw.get(STRAPS), strap::AER.len() as u32);
    let session = block_on(session.configure(&timer)).unwrap();
    assert_eq!(session.asks()[0].training_state(), 2);
    let session = block_on(session.perst(&timer)).unwrap();
    assert_eq!(session.asks()[0].training_state(), 4);
    let session = block_on(session.train(&timer)).unwrap();
    assert_eq!(session.asks()[0].training_state(), 6);
    block_on(session.update(&[Some(2), None], &timer)).unwrap();
    // The logical bridge in the ASK sent back.
    // SAFETY: the session is gone and the model is synchronous.
    assert_eq!(unsafe { ptr.add(0x16).read() } & 31, 2);
}

#[test]
fn refuses_a_sata_logical_bridge_after_a_valid_one_without_a_command() {
    let timer = ManualTimer::ticking();
    let mut ram = std::boxed::Box::new(Ram([0; DMA_SIZE]));
    let ptr = ram.0.as_mut_ptr();
    let hw = setup(ptr);
    let prepared = Prepared::new(0, &[0, 2, 3], &[pcie(), sata()]).unwrap();
    // SAFETY: `ram` lives to the end of the test.
    let session = unsafe { session(&hw, ptr, prepared) };
    let trained = block_on(async {
        let mapped = session.submit(&timer).await?.map(&timer).await?;
        let reset = mapped.configure(&timer).await?.perst(&timer).await?;
        reset.train(&timer).await
    })
    .unwrap();
    let commands = hw.get(COMMANDS);
    assert_eq!(
        block_on(trained.update(&[Some(2), Some(1)], &timer)),
        Err(Error::Buffer)
    );
    assert_eq!(hw.get(COMMANDS), commands);
}

#[test]
fn a_changed_byte_anywhere_shows() {
    let mut ram = std::boxed::Box::new(Ram([GUARD; DMA_SIZE]));
    let ptr = ram.0.as_mut_ptr();
    // SAFETY: `ram` lives to the end of the test and nothing else uses it.
    let dma = unsafe { Dma::new(ptr, DMA_SIZE, 0x1000) }.unwrap();
    for (start, end) in [(0, 64), (0, 11), (3, 5), (5, 47), (8, 24), (9, 9)] {
        assert!(dma.is_filled(start..end, GUARD));
        for at in 0..64 {
            dma.write(at, &[0]);
            assert_eq!(
                dma.is_filled(start..end, GUARD),
                !(start..end).contains(&at)
            );
            dma.write(at, &[GUARD]);
        }
    }
}

#[test]
fn a_write_next_to_the_buffers_ends_the_session() {
    let prepare = || Prepared::new(0, &[0, 2, 3], &[pcie(), sata()]).unwrap();
    let asks = 2 * ASK_BYTES;
    let ancillary = prepare().ancillary.bytes().len();
    assert_ne!(ancillary, 0);
    for stray in [
        asks,
        ANCILLARY_OFFSET - 1,
        ANCILLARY_OFFSET + ancillary,
        DMA_SIZE - 1,
    ] {
        let mut ram = std::boxed::Box::new(Ram([0; DMA_SIZE]));
        let ptr = ram.0.as_mut_ptr();
        let hw = setup(ptr);
        hw.set(MODE, 1);
        hw.set(STRAY, stray as u32);
        // SAFETY: `ram` lives to the end of the iteration.
        let session = unsafe { session(&hw, ptr, prepare()) };
        let timer = ManualTimer::ticking();
        let result = block_on(async { session.submit(&timer).await?.map(&timer).await });
        assert_eq!(result.err(), Some(Error::Guard), "{stray:#x}");
    }
}

#[test]
fn unresolved_dma_ends_the_session() {
    for mode in [3, 4, 5] {
        let mut ram = std::boxed::Box::new(Ram([0; DMA_SIZE]));
        let ptr = ram.0.as_mut_ptr();
        let hw = setup(ptr);
        hw.set(MODE, mode);
        let prepared = Prepared::new(0, &[0, 2, 3], &[pcie()]).unwrap();
        // SAFETY: `ram` lives to the end of the iteration.
        let session = unsafe { session(&hw, ptr, prepared) };
        let timer = ManualTimer::ticking();
        let result = block_on(async { session.submit(&timer).await?.map(&timer).await });
        assert_eq!(
            result.err(),
            Some(match mode {
                3 => Error::Receipt(msg::TRANSFER_ASK, 0),
                4 => Error::Mailbox(mailbox::Error::CompletionTimeout),
                5 => Error::Mailbox(mailbox::Error::Rejected(0xfe)),
                _ => unreachable!(),
            })
        );
    }
}

#[test]
fn preflight_rejects_empty_overlap_fused_off_or_excessive_ports() {
    assert!(matches!(
        Prepared::new(0, &[0, 2, 3], &[]),
        Err(Error::Empty)
    ));
    assert!(matches!(
        Prepared::new(0, &[0, 2, 3], &[pcie(); 33]),
        Err(Error::Capacity)
    ));
    assert!(matches!(
        Prepared::new(0, &[0, 2, 3], &[pcie(), pcie()]),
        Err(Error::Overlap)
    ));
    let mut hotplug = pcie();
    hotplug.port.hotplug = 1;
    assert!(matches!(
        Prepared::new(0, &[0, 2, 3], &[hotplug]),
        Err(Error::Unsupported)
    ));
    let mut disabled = pcie();
    disabled.port = Port::pcie(32, 47);
    assert!(matches!(
        Prepared::new(0, &[0, 2, 3], &[disabled]),
        Err(Error::Lanes(_))
    ));
}
