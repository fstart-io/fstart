// SPDX-License-Identifier: MIT OR Apache-2.0
//! Execute the resets the chipset's setup needs ([`Restart`]). The boot they
//! interrupt goes on after them, so it keeps the try or the request it took.

use fstart_driver_intel::restart::Restart;
use fstart_stage::slot::{BootRegion, tries};

/// A resume took neither, so its reset changes no count.
pub(crate) fn execute(running: &BootRegion, resume: bool, restart: Restart) -> ! {
    if !resume && !tries::continue_after_reset(&fstart_driver_rtc::Cmos, running) {
        fstart_log::warn!(
            "{}: the planned reset counts as a new boot",
            running.label()
        );
    }
    restart.execute()
}
