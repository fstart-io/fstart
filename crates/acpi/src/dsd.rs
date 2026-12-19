//! `_DSD`, device-specific data: sections of properties, each after the UUID
//! that says how to read it. An OS's drivers look the properties up by key.
//!
//! `acpi_dsl!` writes a `_DSD` whose keys and values are all literals. This
//! builder is for the others, such as a reference to a device whose path is
//! chosen while the tables are built.

use alloc::string::String;
use alloc::vec::Vec;

use acpi_tables::Aml;
use acpi_tables::aml::{BufferData, Name, PackageBuilder, Path};

use crate::{AcpiPath, AmlError};

/// A UUID as an AML buffer holds it, which is what `ToUUID` makes of its
/// text.
///
/// A malformed constant does not compile:
///
/// ```compile_fail
/// use fstart_acpi::dsd::Uuid;
/// const SHORT: Uuid = Uuid::new("daffd814-6eba-4d8c-8a91-bc9bbf4aa30");
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Uuid([u8; 16]);

impl Uuid {
    /// Device properties: the keys a driver defines for its device.
    pub const DEVICE_PROPERTIES: Self = Self::new("daffd814-6eba-4d8c-8a91-bc9bbf4aa301");

    /// The UUID written as `xxxxxxxx-xxxx-xxxx-xxxx-xxxxxxxxxxxx`. Panics on
    /// any other text: build it in a `const`, where that is a compile error.
    #[must_use]
    pub const fn new(text: &str) -> Self {
        // Where in the text each byte of the buffer starts: the first three
        // groups are stored least significant byte first.
        const DIGITS: [usize; 16] = [6, 4, 2, 0, 11, 9, 16, 14, 19, 21, 24, 26, 28, 30, 32, 34];
        let text = text.as_bytes();
        assert!(
            text.len() == 36
                && text[8] == b'-'
                && text[13] == b'-'
                && text[18] == b'-'
                && text[23] == b'-',
            "a UUID is 8-4-4-4-12 hexadecimal digits"
        );
        let mut bytes = [0; 16];
        let mut index = 0;
        while index < bytes.len() {
            let at = DIGITS[index];
            bytes[index] = hex(text[at]) << 4 | hex(text[at + 1]);
            index += 1;
        }
        Self(bytes)
    }
}

const fn hex(digit: u8) -> u8 {
    match digit {
        b'0'..=b'9' => digit - b'0',
        b'a'..=b'f' => digit - b'a' + 10,
        b'A'..=b'F' => digit - b'A' + 10,
        _ => panic!("a UUID is 8-4-4-4-12 hexadecimal digits"),
    }
}

/// The value of a property.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Value {
    Integer(u64),
    /// The object at this path, which is not the root.
    Reference(AcpiPath),
}

/// One key of a section and its value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Property<'a> {
    pub key: &'a str,
    pub value: Value,
}

/// The properties to read under one UUID.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Section<'a> {
    pub uuid: Uuid,
    pub properties: &'a [Property<'a>],
}

/// `Name (_DSD, Package () { ToUUID (..), Package () { Package () { key,
/// value }, .. }, .. })`, for the caller's device scope.
///
/// A `_DSD` without sections, a section without properties, a UUID that two
/// sections have and a key that a section has twice are errors: an OS
/// would read nothing, or one of two. So is what AML cannot hold: an empty
/// key, a key that is not ASCII or contains a NUL, and more elements than
/// the byte that counts a package's (127 sections, 255 properties in one).
pub fn aml(sections: &[Section<'_>]) -> Result<Vec<u8>, AmlError> {
    // A section is two elements of the outer package.
    if sections.is_empty() || sections.len() > usize::from(u8::MAX) / 2 {
        return Err(AmlError::InvalidOperand);
    }
    let mut dsd = PackageBuilder::new();
    for (index, section) in sections.iter().enumerate() {
        let properties = section.properties;
        if properties.is_empty()
            || properties.len() > usize::from(u8::MAX)
            || sections[..index].iter().any(|s| s.uuid == section.uuid)
        {
            return Err(AmlError::InvalidOperand);
        }
        let mut set = PackageBuilder::new();
        for (index, property) in properties.iter().enumerate() {
            let earlier = &properties[..index];
            if property.key.is_empty() || earlier.iter().any(|p| p.key == property.key) {
                return Err(AmlError::InvalidOperand);
            }
            let mut pair = PackageBuilder::new();
            pair.add_element(&string(property.key)?);
            match property.value {
                Value::Integer(value) => pair.add_element(&value),
                Value::Reference(path) => {
                    if path.depth() == 0 {
                        return Err(AmlError::InvalidPath);
                    }
                    pair.add_element(&Path::new(path.as_str()));
                }
            }
            set.add_element(&pair);
        }
        dsd.add_element(&BufferData::new(section.uuid.0.to_vec()));
        dsd.add_element(&set);
    }
    let mut bytes = Vec::new();
    Name::new(Path::new("_DSD"), &dsd).to_aml_bytes(&mut bytes);
    Ok(bytes)
}

/// `text` as an AML string: ASCII up to its terminating NUL.
fn string(text: &str) -> Result<String, AmlError> {
    if text.bytes().any(|byte| byte == 0 || !byte.is_ascii()) {
        return Err(AmlError::InvalidOperand);
    }
    Ok(text.into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::format;

    const fn property(key: &str, value: Value) -> Property<'_> {
        Property { key, value }
    }

    fn one<'a>(properties: &'a [Property<'a>]) -> Result<Vec<u8>, AmlError> {
        aml(&[Section {
            uuid: Uuid::DEVICE_PROPERTIES,
            properties,
        }])
    }

    #[test]
    fn rejects_what_an_os_or_aml_cannot_read() {
        let keys: Vec<String> = (0..256).map(|n| format!("key-{n}")).collect();
        let many: Vec<_> = keys
            .iter()
            .map(|key| property(key, Value::Integer(1)))
            .collect();
        assert!(one(&many[..255]).is_ok());
        for properties in [
            &[][..],
            &many,
            &[many[0], many[1], many[0]],
            &[property("", Value::Integer(1))],
            &[property("a\0b", Value::Integer(1))],
            &[property("a", Value::Reference(AcpiPath::ROOT))],
        ] {
            assert!(one(properties).is_err(), "{properties:?}");
        }
        let sections: Vec<_> = (0..128)
            .map(|n| Section {
                uuid: Uuid::new(&format!("daffd814-6eba-4d8c-8a91-bc9bbf4aa3{n:02x}")),
                properties: &many[..1],
            })
            .collect();
        assert!(aml(&sections[..127]).is_ok());
        assert!(aml(&sections).is_err());
        assert!(aml(&[sections[0], sections[1], sections[0]]).is_err());
        assert!(aml(&[]).is_err());
    }
}
