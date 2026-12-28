//! A flash image for a board with an Ampere Altra, laid out as
//! edk2-platforms `Platform/Ampere/buildfw.sh` does. TF-A, the board's
//! settings and the management processors' own data come from the flash of
//! the machine itself; BL33 is ours.
use crate::tfa::bl33_fip;
use rsa::{pss::SigningKey, sha2::Sha256};
use serde::{Deserialize, Serialize};

const FLASH_SIZE: usize = 32 << 20;
/// Ampere's signed container of TF-A.
const TFA: usize = 0x40_0000;
const TFA_MAGIC: &[u8] = b"AMPC";
/// BL33. What is before it stays, what is after it gets erased.
const FIP: usize = 0x60_0000;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AmpereFlash {
    /// The unit that is BL33.
    pub stage_unit: String,
}

impl AmpereFlash {
    /// The input with the contents of the machine's flash.
    pub const FLASH: &str = "flash";
    pub const INPUTS: &[&str] = &[Self::FLASH];
    pub const CAPACITY: u64 = FLASH_SIZE as u64;

    /// `flash` with `bl33` in place of its BL33.
    pub(crate) fn compose(
        flash: &[u8],
        bl33: &[u8],
        key: &SigningKey<Sha256>,
    ) -> Result<Vec<u8>, String> {
        if flash.len() != FLASH_SIZE || !flash[TFA..].starts_with(TFA_MAGIC) {
            return Err(
                "the flash input is not a 32 MiB dump of an Altra's flash with its TF-A".into(),
            );
        }
        let mut image = [&flash[..FIP], &bl33_fip(bl33, key)?].concat();
        if image.len() > FLASH_SIZE {
            return Err("BL33 does not fit the flash".into());
        }
        image.resize(FLASH_SIZE, 0xff);
        Ok(image)
    }
}
