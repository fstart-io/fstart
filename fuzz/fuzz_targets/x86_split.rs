//! The operand split in front of LZMA: joining any bytes, or a split form with
//! a byte changed, never panics. Splitting any bytes, wherever the code in them
//! is said to be, gives a form of the announced size that joins to the same.
#![no_main]

use fstart_ffs::x86_split::{join, split, split_size};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|input: (u16, u16, u8, u8, &[u8])| {
    let (a, b, place, change, data) = input;
    if let Some(size) = split_size(0).and_then(|header| data.len().checked_sub(header as usize)) {
        let _ = join(data, &mut vec![0; size]);
    }

    let at = |place: u16| usize::from(place) % (data.len() + 1);
    let (start, end) = (at(a).min(at(b)), at(a).max(at(b)));
    let mut packed = split(data, start..end);
    assert_eq!(Some(packed.len() as u64), split_size(data.len() as u64));
    let mut back = vec![0; data.len()];
    assert_eq!(join(&packed, &mut back), Ok(()));
    assert_eq!(back, data);

    if let Some(byte) = packed.get_mut(usize::from(place)) {
        *byte ^= change;
        let _ = join(&packed, &mut back);
    }
});
