//! Round-trip the signed boot root and the firmware-to-Linux policy record.
#![no_main]

use fstart_ffs::{root::Root, update_table::UpdateTable};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|bytes: &[u8]| {
    if let Ok(root) = Root::parse(bytes) {
        assert_eq!(Root::parse(&root.encode()), Ok(root));
    }
    if let Some(table) = UpdateTable::parse(bytes) {
        let copy = UpdateTable::parse(&table.encode()).unwrap();
        assert_eq!(copy.contract, table.contract);
        assert_eq!(copy.boot.destination(), table.boot.destination());
    }
    let _ = fstart_image_build::deployment::inspect(bytes);
});
