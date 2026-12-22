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
                unsafe {
                    ram.add(DMA_SIZE - 1).write(0);
                }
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
fn pcie() -> Config<'static> {
    Config {
        port: Port::pcie(0, 3),
        phy: &[],
        speed: &[],
    }
}

#[test]
fn genoa_low_byte_encoding_retains_the_same_phase_and_dma_contract() {
    let mut ram = std::boxed::Box::new(Ram([0; DMA_SIZE]));
    let ptr = ram.0.as_mut_ptr();
    let hw = setup(ptr);
    let prepared = Prepared::new(0, &[0], &[pcie()])
        .unwrap()
        .with_encoding(mailbox::Encoding::LowByte);
    let dma = unsafe { Dma::new(ptr, DMA_SIZE, 0x1000) }.unwrap();
    let mut session = unsafe {
        Session::new(
            hw.smn(),
            dma,
            prepared,
            coherent_model,
            poll(),
            NonZeroU32::new(3).unwrap(),
        )
    }
    .unwrap();
    let timer = ManualTimer::ticking();
    block_on(session.submit(&timer)).unwrap();
    for _ in 0..4 {
        block_on(session.advance(&timer)).unwrap();
    }
    assert_eq!(session.state(), State::Trained);
    block_on(session.update(&[Some(0)], &timer)).unwrap();
    assert_eq!(session.state(), State::Updated);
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
    let dma = unsafe { Dma::new(ptr, DMA_SIZE, 0x1000) }.unwrap();
    let timer = ManualTimer::new();
    // SAFETY: synchronous owned DMA model; no accesses outlive this test.
    let mut session = unsafe {
        Session::new(
            hw.smn(),
            dma,
            prepared,
            coherent_model,
            poll(),
            NonZeroU32::new(3).unwrap(),
        )
    }
    .unwrap();
    block_on(session.submit(&timer)).unwrap();
    block_on(session.advance(&timer)).unwrap();
    assert_eq!(
        &session.asks().unwrap()[0].bytes()[..4],
        &0x0041_006fu32.to_le_bytes()
    );
    let commands = hw.get(COMMANDS);
    assert_eq!(
        block_on(session.write_strap(strap::instance(1, 0), strap::AER_EN, 1, &timer)),
        Err(Error::Unsupported)
    );
    assert_eq!(hw.get(COMMANDS), commands);
    for _ in 0..3 {
        block_on(session.advance(&timer)).unwrap();
    }
    block_on(session.update(&[Some(2)], &timer)).unwrap();
    assert_eq!(session.state(), State::Updated);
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
    let dma = unsafe { Dma::new(ptr, DMA_SIZE, 0x1000) }.unwrap();
    let timer = ManualTimer::new();
    // SAFETY: the synchronous host model owns the DMA window.
    let mut owner = unsafe {
        Session::new(
            hw.smn(),
            dma,
            prepared,
            coherent_model,
            poll(),
            NonZeroU32::new(3).unwrap(),
        )
    }
    .unwrap();
    block_on(owner.submit(&timer)).unwrap();
    block_on(owner.advance(&timer)).unwrap();
    let map = ports::bind(
        &wrappers,
        &[endpoints[0].port],
        owner.asks().unwrap(),
        &[[0; 17]; 8],
    )
    .unwrap();
    assert_eq!((map[0].ios, map[0].slot, map[0].devfn), (1, 0, 9));
    let mut bonus = map[0];
    bonus.slot = 9;
    block_on(owner.configure_brh_cores(&[map[0], bonus, map[0]], &[8], &timer)).unwrap();
    assert_eq!(
        hw.get(STRAPS) as usize,
        crate::dxio::brh::ports::WRAPPER_STRAPS.len()
    );
    assert_eq!(
        block_on(owner.release_ubm_perst(1, 0, 0, &timer)),
        Err(Error::State)
    );
    block_on(owner.advance(&timer)).unwrap();
    assert_eq!(
        block_on(owner.configure_brh_cores(&map, &[], &timer)),
        Err(Error::State)
    );
    block_on(owner.advance(&timer)).unwrap();
    block_on(owner.release_ubm_perst(1, 0, 0, &timer)).unwrap();
    block_on(owner.advance(&timer)).unwrap();
    assert_eq!(owner.asks().unwrap()[0].training_state(), ports::TRAINED);
    block_on(owner.update(&[Some(map[0].logical_bridge)], &timer)).unwrap();
    assert_eq!(owner.state(), State::Updated);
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
    let dma = unsafe { Dma::new(ptr, DMA_SIZE, 0x1000) }.unwrap();
    let mut session = unsafe {
        Session::new(
            hw.smn(),
            dma,
            prepared,
            coherent_model,
            poll(),
            NonZeroU32::new(3).unwrap(),
        )
    }
    .unwrap();
    block_on(session.submit(&ManualTimer::ticking())).unwrap();
    assert_eq!(session.state(), State::Submitted);
}

#[test]
fn complete_wire_sequence_and_snapshots_without_claiming_hardware_training() {
    let mut ram = std::boxed::Box::new(Ram([0; DMA_SIZE]));
    let ptr = ram.0.as_mut_ptr();
    let hw = setup(ptr);
    let mut sata = Port::pcie(92, 95);
    sata.kind = ask::Kind::Sata;
    let prepared = Prepared::new(
        0,
        &[0, 2, 3],
        &[
            pcie(),
            Config {
                port: sata,
                phy: &[],
                speed: &[0x1c07, 0x2107, 0x08002807],
            },
        ],
    )
    .unwrap();
    let dma = unsafe { Dma::new(ptr, DMA_SIZE, 0x1000) }.unwrap();
    // SAFETY: synchronous, coherent host model; the backing RAM outlives
    // this controller and it has no asynchronous access after teardown.
    let mut session = unsafe {
        Session::new(
            hw.smn(),
            dma,
            prepared,
            coherent_model,
            poll(),
            NonZeroU32::new(3).unwrap(),
        )
    }
    .unwrap();
    assert_eq!(
        block_on(session.advance(&ManualTimer::ticking())),
        Err(Error::State)
    );
    block_on(session.submit(&ManualTimer::ticking())).unwrap();
    assert_eq!(
        block_on(session.write_strap(
            strap::instance(0, 0),
            strap::AER_EN,
            1,
            &ManualTimer::ticking()
        )),
        Err(Error::State)
    );
    for (phase, status) in [
        (State::Mapped, 1),
        (State::Configured, 2),
        (State::Perst, 4),
        (State::Trained, 6),
    ] {
        block_on(session.advance(&ManualTimer::ticking())).unwrap();
        assert_eq!(session.state(), phase);
        assert_eq!(session.asks().unwrap()[0].training_state(), status);
        if phase == State::Mapped {
            for (index, value) in strap::AER {
                block_on(session.write_strap(
                    strap::instance(2, 1),
                    index,
                    value,
                    &ManualTimer::ticking(),
                ))
                .unwrap();
            }
            assert_eq!(session.state(), State::Mapped);
            assert_eq!(hw.get(STRAPS), strap::AER.len() as u32);
        }
    }
    assert_eq!(
        block_on(session.update(&[Some(2), Some(1)], &ManualTimer::ticking())),
        Err(Error::Buffer)
    );
    block_on(session.update(&[Some(2), None], &ManualTimer::ticking())).unwrap();
    assert_eq!(session.state(), State::Updated);
    assert_eq!(session.asks().unwrap()[0].bytes()[0x16] & 31, 2);
}

#[test]
fn bad_guard_or_unresolved_dma_poison_and_cannot_be_bypassed() {
    for mode in [1, 3, 4, 5] {
        let mut ram = std::boxed::Box::new(Ram([0; DMA_SIZE]));
        let ptr = ram.0.as_mut_ptr();
        let hw = setup(ptr);
        hw.set(MODE, mode);
        let prepared = Prepared::new(0, &[0, 2, 3], &[pcie()]).unwrap();
        let dma = unsafe { Dma::new(ptr, DMA_SIZE, 0x1000) }.unwrap();
        let mut session = unsafe {
            Session::new(
                hw.smn(),
                dma,
                prepared,
                coherent_model,
                poll(),
                NonZeroU32::new(3).unwrap(),
            )
        }
        .unwrap();
        let error = if mode == 1 {
            block_on(session.submit(&ManualTimer::ticking())).unwrap();
            block_on(session.advance(&ManualTimer::ticking()))
        } else {
            block_on(session.submit(&ManualTimer::ticking()))
        };
        assert_eq!(
            error,
            Err(match mode {
                1 => Error::Guard,
                3 => Error::Receipt(msg::TRANSFER_ASK, 0),
                4 => Error::Mailbox(mailbox::Error::CompletionTimeout),
                5 => Error::Mailbox(mailbox::Error::Rejected(0xfe)),
                _ => unreachable!(),
            })
        );
        assert_eq!(session.state(), State::Poisoned);
        let commands = hw.get(COMMANDS);
        assert!(session.asks().is_err());
        assert_eq!(
            block_on(session.advance(&ManualTimer::ticking())),
            Err(Error::State)
        );
        assert_eq!(
            block_on(session.submit(&ManualTimer::ticking())),
            Err(Error::State)
        );
        assert_eq!(hw.get(COMMANDS), commands);
        // The synchronous model has now stopped; no pointer can be reused
        // before real firmware ownership is re-established/reset on hardware.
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
