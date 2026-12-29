//! AML `ThermalZone` (`5B 85`) construct.

extern crate alloc;

use alloc::vec::Vec;

use acpi_tables::aml::Path;
use acpi_tables::{Aml, AmlSink};

/// AML opcode constants.
const EXT_OP_PREFIX: u8 = 0x5B;
const THERMAL_ZONE_OP: u8 = 0x85;

/// AML `ThermalZone` object.
///
/// Declares a named thermal zone scope containing child objects.
/// The name must be a valid 4-character ACPI NameSeg (e.g., "TZ00").
///
/// # AML encoding
///
/// ```text
/// ExtOpPrefix (0x5B) ThermalZoneOp (0x85) PkgLength NameString ObjectList
/// ```
///
/// # Example
///
/// ```ignore
/// use fstart_acpi::ext::thermal_zone::ThermalZone;
/// use acpi_tables::aml::{Path, Name, Method, Return};
///
/// // _TMP method returning 3000 (300.0 K = 26.85 C in tenths of Kelvin)
/// let temp = 3000u32;
/// let ret = Return::new(&temp);
/// let tmp_method = Method::new("_TMP".into(), 0, false, vec![&ret]);
///
/// // Critical temperature: 373.15 K (100 C) = 3732 tenths of Kelvin
/// let crt_val = 3732u32;
/// let crt = Name::new("_CRT".into(), &crt_val);
///
/// let tz = ThermalZone::new("TZ00".into(), vec![&tmp_method, &crt]);
/// ```
pub struct ThermalZone<'a> {
    name: Path,
    children: Vec<&'a dyn Aml>,
}

impl<'a> ThermalZone<'a> {
    /// Create a ThermalZone with the given name and child objects.
    pub fn new(name: Path, children: Vec<&'a dyn Aml>) -> Self {
        Self { name, children }
    }
}

impl Aml for ThermalZone<'_> {
    fn to_aml_bytes(&self, sink: &mut dyn AmlSink) {
        // Serialize name and children to temp buffers to measure size.
        let mut name_bytes = Vec::new();
        self.name.to_aml_bytes(&mut name_bytes);

        let mut child_bytes = Vec::new();
        for child in &self.children {
            child.to_aml_bytes(&mut child_bytes);
        }

        let content_len = name_bytes.len() + child_bytes.len();
        let (pkg_len, width) = crate::aml_linker::package_length(content_len)
            .expect("a thermal zone is smaller than 256 MiB");

        sink.byte(EXT_OP_PREFIX);
        sink.byte(THERMAL_ZONE_OP);
        sink.vec(&pkg_len[..width]);
        sink.vec(&name_bytes);
        sink.vec(&child_bytes);
    }
}
