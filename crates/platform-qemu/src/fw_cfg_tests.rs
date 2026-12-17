//! fw_cfg checks with a byte-stream transport.

extern crate std;

use super::*;
use std::cell::Cell;

#[derive(Clone, Copy)]
struct Mock<'a> {
    cpus: &'a [u8],
    selector: &'a Cell<u16>,
    position: &'a Cell<usize>,
}

impl FwCfgTransport for Mock<'_> {
    fn select(self, selector: u16) {
        self.selector.set(selector);
        self.position.set(0);
    }

    fn read_byte(self) -> u8 {
        assert_eq!(self.selector.get(), FW_CFG_NB_CPUS, "unknown test selector");
        let pos = self.position.get();
        self.position.set(pos + 1);
        self.cpus[pos]
    }
}

#[test]
fn cpu_count_reads_online_cpus_not_hotplug_capacity() {
    for count in [0u16, 1, 4, 256] {
        let (cpus, selector, position) = (count.to_le_bytes(), Cell::new(0), Cell::new(0));
        let cfg = QemuFwCfg::new(Mock {
            cpus: &cpus,
            selector: &selector,
            position: &position,
        });
        assert_eq!(cfg.cpu_count(), count.max(1));
    }
}
