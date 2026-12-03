use super::*;
use core::sync::atomic::{AtomicUsize, Ordering};
use fstart_core::services::ServiceError;
use fstart_crypto::digest::hash_sha256;
use fstart_ffs::root::BootstrapRole;

struct ChangingMedia {
    first: &'static [u8],
    later: &'static [u8],
    reads: AtomicUsize,
    short: bool,
}
impl BootMedia for ChangingMedia {
    fn read_at(&self, offset: usize, buf: &mut [u8]) -> Result<usize, ServiceError> {
        let bytes = if self.reads.fetch_add(1, Ordering::Relaxed) == 0 {
            self.first
        } else {
            self.later
        };
        let end = offset
            .checked_add(buf.len())
            .ok_or(ServiceError::InvalidParam)?;
        buf.copy_from_slice(bytes.get(offset..end).ok_or(ServiceError::InvalidParam)?);
        Ok(buf.len() - usize::from(self.short))
    }
    fn size(&self) -> usize {
        self.first.len()
    }
}
fn medium(first: &'static [u8]) -> ChangingMedia {
    ChangingMedia {
        first,
        later: first,
        reads: AtomicUsize::new(0),
        short: false,
    }
}
fn descriptor(stored: &[u8], loaded: &[u8], compression: Compression) -> BootstrapDescriptor {
    BootstrapDescriptor {
        role: BootstrapRole::Mainstage,
        compression,
        offset: 0,
        stored_size: stored.len() as u64,
        loaded_size: loaded.len() as u64,
        load_addr: 0x1000,
        entry_offset: 0,
        scratch_size: if compression != Compression::None {
            (stored.len() + loaded.len()) as u64
        } else {
            0
        },
        stored_digest: hash_sha256(stored),
        loaded_digest: hash_sha256(loaded),
    }
}

#[test]
fn short_reads_and_truncation_fail() {
    let descriptor = descriptor(b"hello", b"hello", Compression::None);
    let mut workspace = [0; 5];
    let mut media = medium(b"hello");
    media.short = true;
    assert_eq!(
        load_bootstrap_into(
            &media,
            &descriptor,
            &mut workspace,
            &Lz4,
            &Measurement::NONE
        ),
        Err(LoadError::Io)
    );
    assert_eq!(
        load_bootstrap_into(
            &medium(b"hell"),
            &descriptor,
            &mut workspace,
            &Lz4,
            &Measurement::NONE
        ),
        Err(LoadError::Bounds)
    );
}

#[test]
fn bounds_and_reservations_fail_before_writes() {
    let media = medium(b"hello");
    let mut output = [0x77; 5];
    let mut descriptor = descriptor(b"hello", b"hello", Compression::None);
    descriptor.load_addr = output.as_mut_ptr() as u64;
    let writable = [MemoryWindow {
        start: descriptor.load_addr,
        size: 5,
    }];
    let policy = MemoryPolicy {
        writable: &writable,
        reserved: &writable,
        entry_alignment: 1,
    };
    // SAFETY: a real owned mapped buffer is supplied, but the reservation must
    // reject it before the loader forms a destination borrow or reads media.
    assert!(matches!(
        unsafe { load_bootstrap(&media, &descriptor, &policy, &Lz4, &Measurement::NONE) },
        Err(LoadError::MemoryPolicy)
    ));
    assert_eq!(output, [0x77; 5]);
    assert_eq!(media.reads.load(Ordering::Relaxed), 0);
    assert!(!policy.permits(u64::MAX - 2, 5));
    descriptor.entry_offset = descriptor.loaded_size;
    assert!(bootstrap_footprint(&descriptor).is_err());
}

#[test]
fn empty_half_open_windows_do_not_overlap() {
    let outer = MemoryWindow {
        start: 10,
        size: 10,
    };
    let empty_inside = MemoryWindow { start: 15, size: 0 };
    assert!(!outer.overlaps(empty_inside));
    assert!(!empty_inside.overlaps(outer));

    let overflowing = MemoryWindow {
        start: u64::MAX,
        size: 2,
    };
    assert!(outer.overlaps(overflowing));
    assert!(overflowing.overlaps(outer));
}

#[test]
fn compressed_input_window_cannot_wrap_the_address_space() {
    // The output fits below 2^64, but the scratch input behind it would wrap.
    let mut descriptor = descriptor(b"stored", b"loaded!", Compression::Lz4);
    descriptor.load_addr = u64::MAX - descriptor.loaded_size;
    assert!(descriptor.validate(u64::MAX).is_ok());
    assert_eq!(bootstrap_footprint(&descriptor), Err(LoadError::Bounds));
    // One byte lower in the address space still wraps the input end.
    descriptor.load_addr = u64::MAX - descriptor.loaded_size - descriptor.stored_size + 1;
    assert_eq!(bootstrap_footprint(&descriptor), Err(LoadError::Bounds));
    descriptor.load_addr -= 1;
    assert_eq!(bootstrap_footprint(&descriptor), Ok(13));
    let input = stored_input(&descriptor).unwrap();
    assert_eq!(input.end(), Some(u64::MAX));
}

#[test]
fn uncompressed_bytes_are_checked_at_destination() {
    let descriptor = descriptor(b"hello", b"hello", Compression::None);
    let mut workspace = [0; 5];
    assert_eq!(
        load_bootstrap_into(
            &medium(b"HELLO"),
            &descriptor,
            &mut workspace,
            &Lz4,
            &Measurement::NONE
        ),
        Err(LoadError::StoredDigest)
    );
    assert_eq!(
        load_bootstrap_into(
            &medium(b"hello"),
            &descriptor,
            &mut workspace,
            &Lz4,
            &Measurement::NONE
        ),
        Ok(())
    );
    assert_eq!(&workspace, b"hello");
}

#[cfg(feature = "lzma")]
#[test]
fn lzma_bootstrap_load_checks_size_and_decode_limits() {
    // LZMA-Alone, known output size, 1 MiB dictionary.
    const STORED: &[u8; 43] = b"\x5d\x00\x00\x10\x00\xa0\x02\x00\x00\x00\x00\x00\x00\x00\x39\x18\x49\xff\x2b\x5c\xe2\x7f\x71\x0c\xa1\x4f\x86\x95\x7e\xfc\xae\x47\x50\x2b\x02\x1f\x4a\xff\xff\xfd\x90\x10\x00";
    let mut loaded = [0; 672];
    loaded.as_chunks_mut::<14>().0.fill(*b"ramstage data ");
    let descriptor = descriptor(STORED, &loaded, Compression::Lzma);
    let mut workspace = [0; 672 + STORED.len()];
    assert_eq!(
        load_bootstrap_into(
            &medium(STORED),
            &descriptor,
            &mut workspace,
            &Lzma,
            &Measurement::NONE
        ),
        Ok(())
    );
    assert_eq!(workspace[..loaded.len()], loaded);

    let mut too_large = *STORED;
    too_large[1..5].copy_from_slice(&(2u32 << 20).to_le_bytes());
    assert_eq!(
        Lzma.decompress(Compression::Lzma, &too_large, &mut loaded),
        Err(LoadError::Decompression)
    );
    assert_eq!(
        Lzma.decompress(Compression::Lzma, &STORED[..25], &mut loaded),
        Err(LoadError::Decompression)
    );
    assert_eq!(
        Lzma.decompress(Compression::Lzma, STORED, &mut loaded[..671]),
        Err(LoadError::Decompression)
    );
}

#[test]
fn decoder_consumes_the_single_verified_media_read() {
    let media = ChangingMedia {
        first: b"\x50hello",
        later: b"\x50EVIL!",
        reads: AtomicUsize::new(0),
        short: false,
    };
    let descriptor = descriptor(b"\x50hello", b"hello", Compression::Lz4);
    let mut workspace = [0; 11];
    assert_eq!(
        load_bootstrap_into(
            &media,
            &descriptor,
            &mut workspace,
            &Lz4,
            &Measurement::NONE
        ),
        Ok(())
    );
    assert_eq!(&workspace[..5], b"hello");
    assert_eq!(media.reads.load(Ordering::Relaxed), 1);
}

#[test]
fn bad_stored_hash_prevents_decompression_and_bad_output_prevents_entry() {
    let media = medium(b"\x50hello");
    let mut descriptor = descriptor(b"\x50hello", b"hello", Compression::Lz4);
    descriptor.stored_digest[0] ^= 1;
    let mut workspace = [0x77; 11];
    assert_eq!(
        load_bootstrap_into(
            &media,
            &descriptor,
            &mut workspace,
            &Lz4,
            &Measurement::NONE
        ),
        Err(LoadError::StoredDigest)
    );
    assert_eq!(&workspace[..5], &[0x77; 5]);
    descriptor.stored_digest[0] ^= 1;
    descriptor.loaded_digest[0] ^= 1;
    descriptor.load_addr = workspace.as_mut_ptr() as u64;
    let writable = [MemoryWindow {
        start: descriptor.load_addr,
        size: 11,
    }];
    let policy = MemoryPolicy {
        writable: &writable,
        reserved: &[],
        entry_alignment: 1,
    };
    // SAFETY: the entire workspace is exclusively writable for this call.
    assert!(matches!(
        unsafe { load_bootstrap(&media, &descriptor, &policy, &Lz4, &Measurement::NONE) },
        Err(LoadError::LoadedDigest)
    ));
}

#[test]
fn scratch_and_exact_decoded_length_are_enforced() {
    let mut descriptor = descriptor(b"\x50hello", b"hello", Compression::Lz4);
    let media = medium(b"\x50hello");
    assert_eq!(
        load_bootstrap_into(&media, &descriptor, &mut [0; 10], &Lz4, &Measurement::NONE),
        Err(LoadError::Bounds)
    );
    descriptor.scratch_size = 10;
    assert_eq!(
        load_bootstrap_into(&media, &descriptor, &mut [0; 11], &Lz4, &Measurement::NONE),
        Err(LoadError::Bounds)
    );
    descriptor.loaded_size = 6;
    descriptor.scratch_size = 12;
    assert_eq!(
        load_bootstrap_into(&media, &descriptor, &mut [0; 12], &Lz4, &Measurement::NONE),
        Err(LoadError::Decompression)
    );
}

#[test]
fn a_stage_without_a_decoder_rejects_compressed_images() {
    let compressed = descriptor(b"\x50hello", b"hello", Compression::Lz4);
    let mut workspace = [0x77; 11];
    assert_eq!(
        load_bootstrap_into(
            &medium(b"\x50hello"),
            &compressed,
            &mut workspace,
            &Stored,
            &Measurement::NONE
        ),
        Err(LoadError::Unsupported)
    );
    assert_eq!(&workspace[..5], &[0x77; 5]);
    let stored = descriptor(b"hello", b"hello", Compression::None);
    assert_eq!(
        load_bootstrap_into(
            &medium(b"hello"),
            &stored,
            &mut [0; 5],
            &Stored,
            &Measurement::NONE
        ),
        Ok(())
    );
}

#[test]
fn unverified_bytes_never_reach_the_decoder() {
    struct Panics;
    impl Codec for Panics {
        fn supports(&self, _: Compression) -> bool {
            true
        }
        fn decompress(&self, _: Compression, _: &[u8], _: &mut [u8]) -> Result<(), LoadError> {
            panic!("decoder saw unverified bytes")
        }
    }
    let mut descriptor = descriptor(b"\x50hello", b"hello", Compression::Lz4);
    descriptor.stored_digest[0] ^= 1;
    assert_eq!(
        load_bootstrap_into(
            &medium(b"\x50hello"),
            &descriptor,
            &mut [0; 11],
            &Panics,
            &Measurement::NONE
        ),
        Err(LoadError::StoredDigest)
    );
}

/// Records the digest of every measurement.
struct Log {
    count: AtomicUsize,
    last: core::sync::atomic::AtomicU64,
}

impl Measure for Log {
    fn measure(&self, event: &Event<'_>, bytes: &[u8]) {
        assert_eq!(event.description, "file");
        self.count.fetch_add(1, Ordering::Relaxed);
        let digest = hash_sha256(bytes);
        let head = u64::from_le_bytes(digest[..8].try_into().unwrap());
        self.last.store(head, Ordering::Relaxed);
    }
}

fn measurement(log: &Log) -> Measurement<'_> {
    Measurement {
        log,
        event: Event {
            pcr: 0,
            kind: 0,
            description: "file",
            base: 0,
        },
    }
}

fn head(bytes: &[u8]) -> u64 {
    u64::from_le_bytes(hash_sha256(bytes)[..8].try_into().unwrap())
}

#[test]
fn the_verified_stored_bytes_are_measured_once() {
    // The media changes after the first read: the measurement is of the
    // bytes read, verified and decoded, not of a second read.
    let media = ChangingMedia {
        first: b"\x50hello",
        later: b"\x50EVIL!",
        reads: AtomicUsize::new(0),
        short: false,
    };
    let log = Log {
        count: AtomicUsize::new(0),
        last: Default::default(),
    };
    let descriptor = descriptor(b"\x50hello", b"hello", Compression::Lz4);
    let mut workspace = [0; 11];
    assert_eq!(
        load_bootstrap_into(
            &media,
            &descriptor,
            &mut workspace,
            &Lz4,
            &measurement(&log)
        ),
        Ok(())
    );
    assert_eq!(log.count.load(Ordering::Relaxed), 1);
    assert_eq!(log.last.load(Ordering::Relaxed), head(b"\x50hello"));
}

#[test]
fn bytes_that_fail_their_digest_are_not_measured() {
    let log = Log {
        count: AtomicUsize::new(0),
        last: Default::default(),
    };
    let descriptor = descriptor(b"hello", b"hello", Compression::None);
    assert_eq!(
        load_bootstrap_into(
            &medium(b"HELLO"),
            &descriptor,
            &mut [0; 5],
            &Stored,
            &measurement(&log)
        ),
        Err(LoadError::StoredDigest)
    );
    assert_eq!(log.count.load(Ordering::Relaxed), 0);
}

#[test]
fn in_place_bytes_are_measured_only_when_mapped_and_matching() {
    struct Mapped(&'static [u8]);
    impl BootMedia for Mapped {
        fn read_at(&self, _: usize, _: &mut [u8]) -> Result<usize, ServiceError> {
            Err(ServiceError::NotSupported)
        }
        fn size(&self) -> usize {
            self.0.len()
        }
        fn map(&self, offset: usize, len: usize) -> Option<&[u8]> {
            let end = offset.checked_add(len)?;
            self.0.get(offset..end)
        }
    }
    let log = Log {
        count: AtomicUsize::new(0),
        last: Default::default(),
    };
    let media = Mapped(b"xxhelloxx");
    assert!(
        InPlace::new(&media, 2, 5)
            .unwrap()
            .check::<Sha256>(&hash_sha256(b"HELLO"))
            .is_err()
    );
    InPlace::new(&media, 2, 5)
        .unwrap()
        .check::<Sha256>(&hash_sha256(b"hello"))
        .unwrap()
        .measure(&measurement(&log));
    assert_eq!(log.count.load(Ordering::Relaxed), 1);
    assert_eq!(log.last.load(Ordering::Relaxed), head(b"hello"));
    assert!(InPlace::new(&media, 6, 5).is_err());
    assert!(InPlace::new(&medium(b"hello"), 0, 5).is_err());
}

#[test]
fn load_bootstrap_with_scratch_supports_exact_fit_output_and_rejects_overlap() {
    let mut output = [0u8; 5];
    let mut scratch = [0u8; 6];
    let load_addr = output.as_mut_ptr() as u64;
    let mut desc = descriptor(b"\x50hello", b"hello", Compression::Lz4);
    desc.load_addr = load_addr;
    let writable = [MemoryWindow {
        start: load_addr,
        size: output.len() as u64,
    }];
    let policy = MemoryPolicy {
        writable: &writable,
        reserved: &[],
        entry_alignment: 1,
    };
    let media = medium(b"\x50hello");

    // Standard `load_bootstrap` rejects because `output` only fits `loaded_size`,
    // not `loaded_size + stored_size`.
    assert_eq!(
        unsafe { load_bootstrap(&media, &desc, &policy, &Lz4, &Measurement::NONE) }.unwrap_err(),
        LoadError::MemoryPolicy
    );

    // Too-small scratch is rejected with `Bounds`.
    assert_eq!(
        unsafe {
            load_bootstrap_with_scratch(
                &media,
                &desc,
                &policy,
                &mut scratch[..5],
                &Lz4,
                &Measurement::NONE,
            )
        }
        .unwrap_err(),
        LoadError::Bounds
    );

    // Scratch overlapping `output` is rejected with `MemoryPolicy` without UB.
    let mut overlap = [0u8; 11];
    let ov_addr = overlap.as_mut_ptr() as u64;
    let mut ov_desc = desc;
    ov_desc.load_addr = ov_addr;
    let ov_writable = [MemoryWindow {
        start: ov_addr,
        size: 5,
    }];
    let ov_policy = MemoryPolicy {
        writable: &ov_writable,
        reserved: &[],
        entry_alignment: 1,
    };
    assert_eq!(
        unsafe {
            load_bootstrap_with_scratch(
                &media,
                &ov_desc,
                &ov_policy,
                &mut overlap[2..8],
                &Lz4,
                &Measurement::NONE,
            )
        }
        .unwrap_err(),
        LoadError::MemoryPolicy
    );

    // Tail of `scratch` beyond `stored_size` overlapping `output` is also rejected.
    let mut tail_overlap = [0u8; 16];
    let tail_out_addr = unsafe { tail_overlap.as_mut_ptr().add(10) } as u64;
    let mut tail_desc = desc;
    tail_desc.load_addr = tail_out_addr;
    let tail_writable = [MemoryWindow {
        start: tail_out_addr,
        size: 5,
    }];
    let tail_policy = MemoryPolicy {
        writable: &tail_writable,
        reserved: &[],
        entry_alignment: 1,
    };
    assert_eq!(
        unsafe {
            load_bootstrap_with_scratch(
                &media,
                &tail_desc,
                &tail_policy,
                &mut tail_overlap[..12],
                &Lz4,
                &Measurement::NONE,
            )
        }
        .unwrap_err(),
        LoadError::MemoryPolicy
    );

    // Uncompressed load also rejects an overlapping `scratch` slice.
    let mut uncomp_desc = descriptor(b"hello", b"hello", Compression::None);
    uncomp_desc.load_addr = ov_addr;
    assert_eq!(
        unsafe {
            load_bootstrap_with_scratch(
                &medium(b"hello"),
                &uncomp_desc,
                &ov_policy,
                &mut overlap[2..8],
                &Stored,
                &Measurement::NONE,
            )
        }
        .unwrap_err(),
        LoadError::MemoryPolicy
    );

    // Disjoint scratch succeeds and populates `output` exactly.
    let exec = unsafe {
        load_bootstrap_with_scratch(
            &media,
            &desc,
            &policy,
            &mut scratch,
            &Lz4,
            &Measurement::NONE,
        )
    }
    .unwrap();
    assert_eq!(exec.entry(), load_addr);
    assert_eq!(&output, b"hello");
}
