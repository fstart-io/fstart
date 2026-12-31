//! Round-trip the signed boot root, bank placement and firmware-to-Linux policy.
#![no_main]

use fstart_ffs::{bank::BankMap, root::Root, update_table::UpdateTable};
use libfuzzer_sys::fuzz_target;
use zerocopy::{FromBytes, IntoBytes};

fuzz_target!(|bytes: &[u8]| {
    if let Ok(root) = Root::parse(bytes) {
        assert_eq!(Root::parse(&root.encode()), Ok(root));
    }
    if let Some(table) = UpdateTable::parse(bytes) {
        let copy = UpdateTable::parse(&table.encode()).unwrap();
        assert_eq!(copy.contract, table.contract);
        assert_eq!(copy.boot.destination(), table.boot.destination());
    }
    if let Ok(map) = BankMap::ref_from_bytes(bytes)
        && let Ok(Some((ro, layout))) = map.decode(0x0400_0000..0x0800_0000)
    {
        layout.validate(ro).unwrap();
        assert_eq!(BankMap::new(layout).as_bytes(), bytes);
    }
    let _ = fstart_image_build::deployment::inspect(bytes);
});
