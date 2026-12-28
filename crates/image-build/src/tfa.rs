//! A signed payload for Arm's Trusted Firmware-A: BL33 and its content
//! certificate in a firmware image package (FIP). What `cert_create` and
//! `fiptool` of TF-A make.
use crate::{assemble::read_private_key, files::Files};
use der::{
    Encode, Sequence,
    asn1::{Null, ObjectIdentifier, OctetString},
};
use rsa::{
    pss::SigningKey,
    sha2::{Digest, Sha256},
    signature::Keypair,
};
use std::{path::Path, str::FromStr};
use sys_rng::SysRng;
use x509_cert::{
    TbsCertificate,
    builder::{self, Builder, CertificateBuilder, profile::BuilderProfile},
    ext::Extension,
    name::Name,
    serial_number::SerialNumber,
    spki::{AlgorithmIdentifier, SubjectPublicKeyInfo, SubjectPublicKeyInfoRef},
    time::{Time, Validity},
};
use zerocopy::{
    Immutable, IntoBytes,
    little_endian::{U32, U64},
};

#[derive(IntoBytes, Immutable)]
#[repr(C)]
struct FipHeader {
    name: U32,
    serial_number: U32,
    flags: U64,
}

/// The table of contents ends with an entry of zeroes at the FIP's end.
#[derive(IntoBytes, Immutable, Default)]
#[repr(C)]
struct FipEntry {
    uuid: [u8; 16],
    offset: U64,
    size: U64,
    flags: U64,
}

/// The size `cert_create` makes.
const FRESH_KEY_BITS: usize = 2048;

const FIP_NAME: u32 = 0xaa64_0001;
/// Any but zero.
const FIP_SERIAL_NUMBER: u32 = 0x1234_5678;
/// `UUID_NON_TRUSTED_FIRMWARE_BL33`.
const BL33: [u8; 16] = 0xd6d0_eea7_fcea_d54b_9782_9934_f234_b6e4_u128.to_be_bytes();
/// `UUID_NON_TRUSTED_FW_CONTENT_CERT`.
const BL33_CERTIFICATE: [u8; 16] = 0x8ec4_c1f3_5d63_e411_a7a9_87ee_40b2_3fa7_u128.to_be_bytes();

/// The FIP of `bl33`, signed with `key`.
pub fn bl33_fip(bl33: &[u8], key: &SigningKey<Sha256>) -> Result<Vec<u8>, String> {
    let certificate = content_certificate(bl33, key).map_err(|e| format!("certificate: {e}"))?;
    let files = [(BL33, bl33), (BL33_CERTIFICATE, &certificate)];

    let mut fip = Vec::new();
    fip.extend(
        FipHeader {
            name: FIP_NAME.into(),
            serial_number: FIP_SERIAL_NUMBER.into(),
            flags: U64::ZERO,
        }
        .as_bytes(),
    );
    let mut offset = size_of::<FipHeader>() + (files.len() + 1) * size_of::<FipEntry>();
    for (uuid, file) in files {
        let entry = FipEntry {
            uuid,
            offset: (offset as u64).into(),
            size: (file.len() as u64).into(),
            ..Default::default()
        };
        fip.extend(entry.as_bytes());
        offset += file.len();
    }
    let end = FipEntry {
        offset: (offset as u64).into(),
        ..Default::default()
    };
    fip.extend(end.as_bytes());
    fip.extend(files.iter().flat_map(|(_, file)| *file));
    Ok(fip)
}

/// The RSA key at `path`, or without one a fresh key that is not kept. The
/// certificate carries its own public key, and the TF-A of the ADLINK Altra
/// board takes any.
pub fn signing_key(files: &dyn Files, path: Option<&Path>) -> Result<SigningKey<Sha256>, String> {
    let Some(path) = path else {
        eprintln!("[fstart] no --signing-key; BL33 is signed with a key that is not kept");
        return SigningKey::random(&mut SysRng, FRESH_KEY_BITS).map_err(|e| e.to_string());
    };
    read_private_key(files, path)
        .map(SigningKey::new)
        .map_err(|e| format!("{e}; an RSA one is needed: `openssl genrsa -out key.pem 4096`"))
}

/// What TF-A checks an image against.
#[derive(Sequence)]
struct DigestInfo {
    algorithm: AlgorithmIdentifier<Null>,
    digest: OctetString,
}

/// TF-A's "Non-Trusted Firmware Content Certificate".
struct ContentCertificate {
    name: Name,
    bl33: [u8; 32],
}

/// `NON_TRUSTED_FW_NVCOUNTER_OID`.
const NV_COUNTER: ObjectIdentifier = ObjectIdentifier::new_unwrap("1.3.6.1.4.1.4128.2100.2");
/// `NON_TRUSTED_WORLD_BOOTLOADER_HASH_OID`.
const BL33_HASH: ObjectIdentifier = ObjectIdentifier::new_unwrap("1.3.6.1.4.1.4128.2100.1201");
/// `NON_TRUSTED_FW_CONFIG_HASH_OID`.
const CONFIG_HASH: ObjectIdentifier = ObjectIdentifier::new_unwrap("1.3.6.1.4.1.4128.2100.1202");
const SHA256: ObjectIdentifier = ObjectIdentifier::new_unwrap("2.16.840.1.101.3.4.2.1");

impl BuilderProfile for ContentCertificate {
    fn get_issuer(&self, subject: &Name) -> Name {
        subject.clone()
    }

    fn get_subject(&self) -> Name {
        self.name.clone()
    }

    fn build_extensions(
        &self,
        _: SubjectPublicKeyInfoRef<'_>,
        _: SubjectPublicKeyInfoRef<'_>,
        _: &TbsCertificate,
    ) -> builder::Result<Vec<Extension>> {
        let extension = |extn_id, value: der::Result<Vec<u8>>| -> der::Result<Extension> {
            Ok(Extension {
                extn_id,
                critical: true,
                extn_value: OctetString::new(value?)?,
            })
        };
        let hash = |digest: [u8; 32]| {
            DigestInfo {
                algorithm: AlgorithmIdentifier {
                    oid: SHA256,
                    parameters: Some(Null),
                },
                digest: OctetString::new(digest)?,
            }
            .to_der()
        };
        Ok(vec![
            extension(NV_COUNTER, 0_u8.to_der())?,
            extension(BL33_HASH, hash(self.bl33))?,
            // There is none, but TF-A refuses a certificate without its hash.
            extension(CONFIG_HASH, hash([0; 32]))?,
        ])
    }
}

/// The certificate of `bl33`, signed by `key` itself.
fn content_certificate(bl33: &[u8], key: &SigningKey<Sha256>) -> builder::Result<Vec<u8>> {
    let profile = ContentCertificate {
        name: Name::from_str("CN=Non-Trusted Firmware Content Certificate")?,
        bl33: Sha256::digest(bl33).into(),
    };
    // TF-A has no clock and does not look at it.
    let validity = Validity::new(Time::try_from(std::time::UNIX_EPOCH)?, Time::INFINITY);
    let public_key = SubjectPublicKeyInfo::from_key(&key.verifying_key())?;
    CertificateBuilder::new(profile, SerialNumber::from(1_u32), validity, public_key)?
        .build(key)?
        .to_der()
        .map_err(Into::into)
}
