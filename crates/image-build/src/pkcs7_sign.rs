// SPDX-License-Identifier: MIT OR Apache-2.0
//! RSA-SHA256 PKCS#7/CMS detached signer and self-signed X.509 v3
//! certificate builder for UEFI FMP capsules, over RustCrypto (`rsa`, `cms`,
//! `x509-cert`, `der`).
//!
//! Runs identically on host CLIs (`fbuild`) and browser WASM
//! (`tools/image-web`) with no external `openssl` dependency. Every
//! signature is checked again with `crabefi_pkcs7`, the verifier the
//! firmware runs, before it is returned.

use cms::cert::{CertificateChoices, IssuerAndSerialNumber};
use cms::content_info::{CmsVersion, ContentInfo};
use cms::signed_data::{
    CertificateSet, EncapsulatedContentInfo, SignedData as CmsSignedData, SignerIdentifier,
    SignerInfo, SignerInfos,
};
use const_oid::db::{rfc5911, rfc5912};
use crabefi_pkcs7::cms::SignedData;
use der::asn1::{ObjectIdentifier, OctetString, SetOfVec};
use der::referenced::OwnedToRef;
use der::{Any, Decode, Encode};
use rsa::pkcs1::DecodeRsaPrivateKey;
use rsa::pkcs1v15::{Signature, SigningKey};
use rsa::pkcs8::DecodePrivateKey;
use rsa::signature::{Keypair, SignatureEncoding, Signer};
use rsa::traits::PublicKeyParts;
use sha2_pkcs7::Sha256;
use x509_cert::Certificate;
use x509_cert::attr::Attribute;
use x509_cert::builder::profile::BuilderProfile;
use x509_cert::builder::{Builder, CertificateBuilder};
use x509_cert::ext::pkix::{BasicConstraints, KeyUsage, KeyUsages, SubjectKeyIdentifier};
use x509_cert::name::Name;
use x509_cert::serial_number::SerialNumber;
use x509_cert::spki::{
    AlgorithmIdentifierOwned, SubjectPublicKeyInfoOwned, SubjectPublicKeyInfoRef,
};
use x509_cert::time::{Time, Validity};

struct SelfSignedProfile(Name);

impl BuilderProfile for SelfSignedProfile {
    fn get_issuer(&self, subject: &Name) -> Name {
        subject.clone()
    }

    fn get_subject(&self) -> Name {
        self.0.clone()
    }

    fn build_extensions(
        &self,
        _spk: SubjectPublicKeyInfoRef<'_>,
        _issuer_spk: SubjectPublicKeyInfoRef<'_>,
        _tbs: &x509_cert::certificate::TbsCertificate,
    ) -> x509_cert::builder::Result<Vec<x509_cert::ext::Extension>> {
        Ok(Vec::new())
    }
}

/// Development/CI-only RSA-2048 key for QEMU A/B capsule testing.
///
/// NEVER use this key for production firmware! Production builds must supply
/// their own offline signing key and build in its certificate.
/// SHA-256 digest of the DER-encoded `SubjectPublicKeyInfo` for the
/// deterministic development/CI RSA-2048 capsule key, used by
/// [`validate_capsule_trust_cert_der`] to reject dev certificates in
/// production builds without compiling the private key into non-test code.
const DEV_CAPSULE_SPKI_SHA256: [u8; 32] = [
    0x23, 0x3e, 0x89, 0xd3, 0xc9, 0x11, 0xca, 0xb3, 0xf6, 0x22, 0xc5, 0xee, 0x84, 0x9a, 0x1a, 0xee,
    0x57, 0x06, 0xd5, 0x13, 0x61, 0x74, 0x96, 0xe9, 0x84, 0x7d, 0xaf, 0x8b, 0xa0, 0xbe, 0xea, 0x42,
];

#[cfg(any(test, feature = "dev-keys"))]
pub const DEV_CAPSULE_RSA2048_PEM: &str = "\
-----BEGIN RSA PRIVATE KEY-----
MIIEowIBAAKCAQEA1q/xsM0lLTkVztKkW398qKhY/cnwk7lfh5c+IAgYSfG0e/XG
x3blEXc/uYCHu0PMTB06MFsPvgNN5VF/k+u/gyaK7ZZaOsx/ITNHdm63Ntzjs56/
+6vo7gcl4jdjpOYENR8oZ6hPBBQkBX8vKFBSnxqq2DQEyTqd6a83CSPimC3lbv2t
XdooWhy5adFsUa6l22G5QWX0GXGfccM1t/UYfSO7BMHmaq1ZPibqBuCh2+caH49P
4/WWhn+ZrebuC/VXmUzBUemrNSLGfuMGUAdAsCWZyLDZTxml4jiV3tcUhcbQGZR+
K5G7wORvmOHxAIaNHm3V0SgBRAwx7oeCRqywGQIDAQABAoIBAFb7mGgy5gIpo91V
WQQ9ZguLkerZu+COddcg/ynJPdYP2Tl0PiKo2Gy4LRiCq/vCn26jVOUsr/cjrZbg
61jKZqDDp/xVM5+pJUUVWrnwZ8kRvCwVgOF+KHTwbnf2SygPjdrcEenVtpYHdwTH
IBssWB1gl6HbiajiWALLW/gXEwLmryJbxCBpDZ+lTK2qtS/I8oWRxBXWLEt4ctJs
XxB3HIezynWxYppw0ga6XMWYWz9uXGiwrOFw01ikd2ccjtIEcDvVkkrcPicpPwFI
l2JJZn5VGgVSEd65ZJZBg4yL1oR8Lv+ulZz4vLysbHKrjmwrC1A65vkYgG6D00wP
45/FLZUCgYEA+48KQhhjnhW4ICJpJ3w4EGUKadkT5+INIAZODtF1sYcucUmoAn6c
+XvZHmp+DoiBSt2dJlPLTVNN7NWdur0fR/a+5VmuEVatSq+NAoml7QWgeQ0TTR1z
vKWb3Hdt0vX3hyWyfSzNl+8NEGdyo7dDJh/hI/JZcHDuzpH46bZMRWcCgYEA2npB
7nJF63PKEXIkfk8uRc10iSHwIalfQApZxDwoN8KAIzNMVGWV/ElaRB/+keaj6NDO
j9qixdNuTEYqdxu0+uT0SPe8Z+yZOzCvn05mGe2bTwGNEbSv9EASh9kfx9vt1Ttd
rVCTvpMYcrSt0FmST176TW3vG+W1wf/nf+Bcbn8CgYBkbLcoqbnjG0KVOYeHJtTu
3pdoqCuFL74TodC5o677fz7wJPp4fHlIM8P6m4LVZHNRIuWgrmUD6pS6TpEYQnXh
ccTFpKaT72lg3nJJqA/gbpWgnbKt32sbzXVKbzcdt+noPwlhZWhyFhG+Eb43U2rw
Jlvn0NEZzUvYlXesPYV3UwKBgDYCLRROCXzYJebEKcNTvaOh06Im0p7vqM1DAcfh
+ys1mMma386pQjeYxoi6xAq7Ul+2ZqnnKX/v8X9HhS3mmom/WahEHb4vHf4k3fVq
wxC7zT3tqzrqSOj/gdU1VobollW1FEZI+g0Nfei1Q5aS3fljCEtl1ss1sQXhRhA1
nYPvAoGBAKmk89a4n8+NVtgJAiEW4ZsVG++Jx2D9lhULzhc4T+5Hbd6c3eX/8G3/
hHfYK1ubgLvJYqjcK+yp9H7qnbkkzbUO5uGiMzRFmR8iSGYq6fkyS79hqW1+8n5O
rBtpGsT/FpNUH7/JyKjOQ0tKLTx8oTLu25o0EoITQmsRGT9JZC7p
-----END RSA PRIVATE KEY-----";

/// An RSA private key (1024..=4096 bits) for PKCS#1 v1.5 SHA-256 signing.
#[derive(Clone)]
pub struct RsaPrivateKey {
    key: rsa::PrivateKey,
}

fn error<E: core::fmt::Display>(what: &str) -> impl FnOnce(E) -> String + '_ {
    move |e| format!("{what}: {e}")
}

impl RsaPrivateKey {
    fn checked(key: rsa::PrivateKey) -> Result<Self, String> {
        let bits = key.n().bit_width();
        if !(1024..=4096).contains(&bits) {
            return Err(format!(
                "unsupported RSA modulus length: {bits} bits (expected 1024..=4096)"
            ));
        }
        let e = key.e();
        if e.bit_width() < 2 || !bool::from(e.bit(0)) {
            return Err("RSA public exponent must be an odd integer >= 3".into());
        }
        key.validate()
            .map_err(|e| format!("inconsistent RSA private key: {e}"))?;
        Ok(Self { key })
    }

    /// Parse an RSA private key from PEM (`PRIVATE KEY` PKCS#8 or `RSA PRIVATE KEY` PKCS#1).
    pub fn from_pem(pem: &str) -> Result<Self, String> {
        let (label, der) =
            pem_rfc7468::decode_vec(pem.as_bytes()).map_err(|e| format!("invalid RSA PEM: {e}"))?;
        match label {
            "RSA PRIVATE KEY" => Self::from_pkcs1_der(&der),
            "PRIVATE KEY" => Self::from_pkcs8_der(&der),
            other => Err(format!("unsupported RSA private key PEM label '{other}'")),
        }
    }

    /// Parse an RSA private key from PEM (`PRIVATE KEY` or `RSA PRIVATE KEY`) or raw PKCS#8/PKCS#1 DER.
    pub fn from_pem_or_der(bytes: &[u8]) -> Result<Self, String> {
        let trimmed = bytes.trim_ascii();
        if trimmed.starts_with(b"-----BEGIN ") {
            let pem = core::str::from_utf8(trimmed)
                .map_err(|_| "RSA private key PEM is not valid UTF-8")?;
            return Self::from_pem(pem);
        }
        Self::from_pkcs8_der(bytes)
            .or_else(|_| Self::from_pkcs1_der(bytes))
            .map_err(|_| "invalid RSA private key: expected PKCS#8/PKCS#1 PEM or DER".into())
    }

    /// Parse a PKCS#8 `PrivateKeyInfo` DER blob holding an RSA key.
    pub fn from_pkcs8_der(der: &[u8]) -> Result<Self, String> {
        let key = rsa::PrivateKey::from_pkcs8_der(der)
            .map_err(|e| format!("invalid PKCS#8 RSA private key: {e}"))?;
        Self::checked(key)
    }

    /// Parse a PKCS#1 `RSAPrivateKey` DER blob (two-prime).
    pub fn from_pkcs1_der(der: &[u8]) -> Result<Self, String> {
        let key = rsa::PrivateKey::from_pkcs1_der(der)
            .map_err(|e| format!("invalid PKCS#1 RSA private key: {e}"))?;
        Self::checked(key)
    }

    fn signing_key(&self) -> SigningKey<Sha256> {
        SigningKey::<Sha256>::new(self.key.clone())
    }

    /// The certificate's RSA public key must be this key's.
    fn check_cert(&self, cert: &Certificate) -> Result<(), String> {
        let public = rsa::PublicKey::try_from(
            cert.tbs_certificate()
                .subject_public_key_info()
                .owned_to_ref(),
        )
        .map_err(|_| "X.509 certificate does not contain a valid RSA public key")?;
        if public != self.key.to_public_key() {
            return Err("RSA signing key does not match the provided X.509 certificate".into());
        }
        Ok(())
    }

    /// Check that this key pair matches `cert_der` under the firmware's
    /// verifier (`crabefi_pkcs7`): same public key, and a signature by this
    /// private key verifies against the certificate.
    pub fn verify_matches_cert(&self, cert_der: &[u8]) -> Result<(), String> {
        let cert = Certificate::from_der(cert_der).map_err(error("invalid X.509 certificate"))?;
        self.check_cert(&cert)?;
        let probe = b"fstart-capsule-key-check";
        let signature = self.sign_pkcs1v15_sha256(probe);
        let parsed = crabefi_pkcs7::x509::Certificate::parse(cert_der)
            .map_err(|_| "invalid X.509 DER certificate")?;
        let public = parsed
            .rsa_public_key()
            .map_err(|_| "X.509 certificate does not contain a valid RSA public key")?;
        if !public
            .verify_pkcs1v15_sha256::<128>(&signature, &fstart_crypto::digest::hash_sha256(probe))
        {
            return Err(
                "RSA private key does not cryptographically match the X.509 certificate".into(),
            );
        }
        Ok(())
    }

    /// Modulus length in bytes.
    pub fn modulus_len(&self) -> usize {
        self.key.size()
    }

    /// RSASSA-PKCS1-v1_5 SHA-256 signature over `message`.
    pub fn sign_pkcs1v15_sha256(&self, message: &[u8]) -> Vec<u8> {
        self.signing_key().sign(message).to_vec()
    }

    /// Self-signed X.509 v3 certificate (`sha256WithRSAEncryption`) with
    /// `basicConstraints` CA, `keyUsage` digitalSignature + keyCertSign and a
    /// subject key identifier, as CrabEFI's capsule trust store expects.
    /// Validity runs from 2020 to 2099 so the encoding is reproducible.
    pub fn self_signed_x509_der(
        &self,
        common_name: &str,
        serial: &[u8],
    ) -> Result<Vec<u8>, String> {
        if serial.iter().all(|&b| b == 0) {
            return Err("X.509 serial number must be non-zero".into());
        }
        let signer = self.signing_key();
        let spki = SubjectPublicKeyInfoOwned::from_key(&signer.verifying_key())
            .map_err(|e| format!("RSA public key encoding: {e}"))?;
        let subject: Name = format!("CN={common_name}")
            .parse()
            .map_err(error("X.509 subject"))?;
        let validity = Validity::new(
            Time::UtcTime(
                der::asn1::UtcTime::from_unix_duration(core::time::Duration::from_secs(
                    1_577_836_800, // 2020-01-01T00:00:00Z
                ))
                .map_err(error("X.509 validity"))?,
            ),
            Time::GeneralTime(
                der::asn1::GeneralizedTime::from_unix_duration(core::time::Duration::from_secs(
                    4_102_444_799, // 2099-12-31T23:59:59Z
                ))
                .map_err(error("X.509 validity"))?,
            ),
        );
        let serial = SerialNumber::new(serial).map_err(error("X.509 serial number"))?;
        let ski = SubjectKeyIdentifier(
            OctetString::new(
                &fstart_crypto::digest::hash_sha256(spki.subject_public_key.raw_bytes())[..20],
            )
            .map_err(error("X.509 subject key identifier"))?,
        );
        let mut builder =
            CertificateBuilder::new(SelfSignedProfile(subject), serial, validity, spki)
                .map_err(|e| format!("X.509 certificate: {e}"))?;
        for extension in [
            builder.add_extension(&BasicConstraints {
                ca: true,
                path_len_constraint: None,
            }),
            builder.add_extension(&KeyUsage(
                KeyUsages::DigitalSignature | KeyUsages::KeyCertSign,
            )),
            builder.add_extension(&ski),
        ] {
            extension.map_err(|e| format!("X.509 extension: {e}"))?;
        }
        builder
            .build::<_, Signature>(&signer)
            .map_err(|e| format!("X.509 certificate signing: {e}"))?
            .to_der()
            .map_err(error("X.509 certificate encoding"))
    }

    /// Detached RFC 5652 `ContentInfo(SignedData)` over `content`: SHA-256,
    /// `sha256WithRSAEncryption`, signed `contentType` and `messageDigest`
    /// attributes, the signer identified by issuer and serial number and
    /// `cert_der` carried along. Verified with `crabefi_pkcs7` before it is
    /// returned.
    pub fn sign_pkcs7_detached_sha256(
        &self,
        cert_der: &[u8],
        content: &[u8],
    ) -> Result<Vec<u8>, String> {
        let cert = Certificate::from_der(cert_der).map_err(error("invalid X.509 certificate"))?;
        self.check_cert(&cert)?;
        let digest = fstart_crypto::digest::hash_sha256(content);
        let sha256 = AlgorithmIdentifierOwned {
            oid: rfc5912::ID_SHA_256,
            parameters: None,
        };
        let sig_alg = AlgorithmIdentifierOwned {
            oid: rfc5912::SHA_256_WITH_RSA_ENCRYPTION,
            parameters: Some(Any::null()),
        };
        let detached = EncapsulatedContentInfo {
            econtent_type: rfc5911::ID_DATA,
            econtent: None,
        };

        // RFC 5652 §5.4: SignedAttributes are DER-encoded as a SET OF Attribute
        // (universal tag 0x31) when computing the signature input.
        let content_type_attr = cms_attr(
            rfc5911::ID_CONTENT_TYPE,
            Any::encode_from(&rfc5911::ID_DATA).map_err(error("CMS contentType attribute"))?,
        )?;
        let digest_octet = OctetString::new(digest).map_err(error("CMS messageDigest octet"))?;
        let message_digest_attr = cms_attr(
            rfc5911::ID_MESSAGE_DIGEST,
            Any::encode_from(&digest_octet).map_err(error("CMS messageDigest attribute"))?,
        )?;
        let signed_attrs = SetOfVec::try_from(vec![content_type_attr, message_digest_attr])
            .map_err(error("CMS SignedAttributes"))?;
        let signed_attrs_der = signed_attrs
            .to_der()
            .map_err(error("CMS SignedAttributes encoding"))?;
        let signature = OctetString::new(self.sign_pkcs1v15_sha256(&signed_attrs_der))
            .map_err(error("CMS SignatureValue"))?;

        let sid = SignerIdentifier::IssuerAndSerialNumber(IssuerAndSerialNumber {
            issuer: cert.tbs_certificate().issuer().clone(),
            serial_number: cert.tbs_certificate().serial_number().clone(),
        });
        let signer_info = SignerInfo {
            version: CmsVersion::V1,
            sid,
            digest_alg: sha256.clone(),
            signed_attrs: Some(signed_attrs),
            signature_algorithm: sig_alg,
            signature,
            unsigned_attrs: None,
        };
        let signed_data = CmsSignedData {
            version: CmsVersion::V1,
            digest_algorithms: SetOfVec::try_from(vec![sha256])
                .map_err(error("CMS digestAlgorithms"))?,
            encap_content_info: detached,
            certificates: Some(
                CertificateSet::try_from(vec![CertificateChoices::Certificate(cert)])
                    .map_err(error("CMS certificates"))?,
            ),
            crls: None,
            signer_infos: SignerInfos(
                SetOfVec::try_from(vec![signer_info]).map_err(error("CMS signerInfos"))?,
            ),
        };
        let content_info = ContentInfo {
            content_type: rfc5911::ID_SIGNED_DATA,
            content: Any::encode_from(&signed_data).map_err(error("CMS ContentInfo"))?,
        };
        let cms_der = content_info
            .to_der()
            .map_err(error("CMS SignedData encoding"))?;
        self_verify(cert_der, &cms_der, &digest)?;
        Ok(cms_der)
    }
}

fn cms_attr(oid: ObjectIdentifier, value: Any) -> Result<Attribute, String> {
    let values = SetOfVec::try_from(vec![value]).map_err(error("CMS Attribute values"))?;
    Ok(Attribute { oid, values })
}

/// Check an emitted `SignedData` the way the firmware will.
fn self_verify(cert_der: &[u8], cms_der: &[u8], digest: &[u8; 32]) -> Result<(), String> {
    let parsed = SignedData::parse(cms_der)
        .map_err(|_| "self-verification failed: produced CMS SignedData did not parse")?;
    let signer = parsed
        .signers()
        .next()
        .ok_or("self-verification failed: missing SignerInfo")?
        .map_err(|_| "self-verification failed: malformed SignerInfo")?;
    let attrs = signer
        .signed_attributes
        .ok_or("self-verification failed: missing SignedAttributes")?;
    if attrs.message_digest().ok() != Some(digest.as_slice()) {
        return Err("self-verification failed: messageDigest mismatch".into());
    }
    let public = crabefi_pkcs7::x509::Certificate::parse(cert_der)
        .and_then(|cert| cert.rsa_public_key())
        .map_err(|_| "self-verification failed: certificate RSA key")?;
    if !public.verify_pkcs1v15_sha256::<128>(signer.signature, &attrs.digest()) {
        return Err("self-verification failed: RSA signature verification rejected".into());
    }
    Ok(())
}

/// The deterministic dev/CI RSA-2048 signing key and its self-signed X.509 DER certificate.
#[cfg(any(test, feature = "dev-keys"))]
pub fn dev_capsule_key_and_cert() -> Result<(RsaPrivateKey, Vec<u8>), String> {
    let key = RsaPrivateKey::from_pem(DEV_CAPSULE_RSA2048_PEM)?;
    let cert = key.self_signed_x509_der("fstart dev capsule test key", &[1])?;
    Ok((key, cert))
}

/// Validate an X.509 DER certificate for CrabEFI capsule verification.
///
/// Uses `crabefi_pkcs7` (the exact parser and RSA checks CrabEFI runs in
/// firmware): requires a valid DER X.509 certificate signed with
/// `sha256WithRSAEncryption` carrying a well-formed RSA public key of at most
/// 4096 bits. When `allow_dev_cert` is `false`, rejects any certificate whose
/// RSA public key matches the public development capsule key.
pub fn validate_capsule_trust_cert_der(der: &[u8], allow_dev_cert: bool) -> Result<(), String> {
    let parsed = crabefi_pkcs7::x509::Certificate::parse(der)
        .map_err(|_| "invalid X.509 DER certificate")?;
    let sha256_rsa = crabefi_pkcs7::x509::AlgorithmIdentifier::parse(parsed.signature_algorithm)
        .is_ok_and(|alg| alg.is(crabefi_pkcs7::oid::SHA256_WITH_RSA_ENCRYPTION));
    if !sha256_rsa {
        return Err("capsule trust certificate must be signed with sha256WithRSAEncryption".into());
    }
    let key = parsed
        .rsa_public_key()
        .map_err(|_| "capsule trust certificate does not contain a valid RSA public key")?;
    if !key.is_well_formed() || key.modulus_bits() > 4096 {
        return Err("capsule trust certificate RSA key is malformed or exceeds 4096 bits".into());
    }
    if !allow_dev_cert {
        let cert = Certificate::from_der(der).map_err(error("invalid X.509 DER certificate"))?;
        let spki_der = cert
            .tbs_certificate()
            .subject_public_key_info()
            .to_der()
            .map_err(error("failed to encode certificate SubjectPublicKeyInfo"))?;
        let digest = fstart_crypto::digest::hash_sha256(&spki_der);
        if digest == DEV_CAPSULE_SPKI_SHA256 {
            return Err(
                "refusing public development capsule certificate without dev-keys enabled".into(),
            );
        }
    }
    Ok(())
}

/// Decode an X.509 certificate from PEM (`CERTIFICATE`) or raw DER, verifying
/// that it parses as a valid X.509 certificate carrying an RSA public key
/// acceptable to CrabEFI.
pub fn decode_cert_pem_or_der(bytes: &[u8]) -> Result<Vec<u8>, String> {
    let trimmed = bytes.trim_ascii();
    let der = if trimmed.starts_with(b"-----BEGIN ") {
        let (label, der) = pem_rfc7468::decode_vec(trimmed)
            .map_err(|e| format!("invalid X.509 certificate PEM: {e}"))?;
        if label != "CERTIFICATE" {
            return Err(format!(
                "unsupported X.509 certificate PEM label '{label}' (expected CERTIFICATE)"
            ));
        }
        der
    } else {
        bytes.to_vec()
    };
    validate_capsule_trust_cert_der(&der, true)?;
    let cert = Certificate::from_der(&der).map_err(error("invalid X.509 DER certificate"))?;
    rsa::PublicKey::try_from(
        cert.tbs_certificate()
            .subject_public_key_info()
            .owned_to_ref(),
    )
    .map_err(|_| "X.509 certificate does not contain a valid RSA public key".to_string())?;
    Ok(der)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crabefi_pkcs7::cms::SignerIdentifier as ParsedSignerIdentifier;
    use crabefi_pkcs7::oid;
    use rsa::pkcs1::EncodeRsaPrivateKey;
    use rsa::pkcs8::EncodePrivateKey;
    use rsa::traits::PrivateKeyParts;

    #[test]
    fn self_signed_cert_and_detached_pkcs7_verify_with_crabefi_pkcs7() {
        let (key, cert_der) = dev_capsule_key_and_cert().unwrap();
        let cert = crabefi_pkcs7::x509::Certificate::parse(&cert_der).unwrap();
        let rsa_pub = cert.rsa_public_key().unwrap();
        assert!(rsa_pub.is_well_formed());
        assert_eq!(rsa_pub.modulus_bits(), 2048);

        // Verify self-signature on the X.509 certificate itself.
        let tbs_digest = fstart_crypto::digest::hash_sha256(cert.tbs);
        assert!(rsa_pub.verify_pkcs1v15_sha256::<64>(cert.signature, &tbs_digest));

        // Verify extensions and validity window parse cleanly.
        assert!(cert.validity().is_ok());
        let bc = cert.basic_constraints().unwrap().unwrap();
        assert!(bc.ca);
        let ku = cert.key_usage().unwrap().unwrap();
        assert!(ku.digital_signature());
        assert!(ku.key_cert_sign());
        assert!(cert.subject_key_identifier().unwrap().is_some());

        // Sign a detached payload and verify with crabefi_pkcs7::cms::SignedData.
        let payload = b"fstart UEFI FMP capsule test payload + monotonic count";
        let pkcs7_der = key.sign_pkcs7_detached_sha256(&cert_der, payload).unwrap();
        let signed = SignedData::parse(&pkcs7_der).unwrap();
        assert_eq!(signed.encapsulated_content.content_type, oid::DATA);
        assert!(signed.encapsulated_content.content.is_none());

        let certs: Vec<_> = signed.certificates().collect();
        assert_eq!(certs.len(), 1);
        assert_eq!(certs[0].encoded, cert_der.as_slice());

        let signers: Vec<_> = signed.signers().collect::<Result<Vec<_>, _>>().unwrap();
        assert_eq!(signers.len(), 1);
        let signer = signers[0];
        match signer.identifier {
            ParsedSignerIdentifier::IssuerAndSerialNumber { issuer, serial } => {
                assert_eq!(issuer, cert.issuer);
                assert_eq!(serial, cert.serial);
            }
            other => panic!("unexpected signer id {other:?}"),
        }
        let attrs = signer.signed_attributes.unwrap();
        assert_eq!(attrs.content_type().unwrap(), oid::DATA);
        assert_eq!(
            attrs.message_digest().unwrap(),
            fstart_crypto::digest::hash_sha256(payload).as_slice()
        );
        let attrs_digest = attrs.digest();
        assert!(rsa_pub.verify_pkcs1v15_sha256::<64>(signer.signature, &attrs_digest));

        // Tampering with the signature must fail verification.
        let mut bad_sig = signer.signature.to_vec();
        bad_sig[0] ^= 1;
        assert!(!rsa_pub.verify_pkcs1v15_sha256::<64>(&bad_sig, &attrs_digest));
    }

    #[test]
    fn pkcs8_and_pkcs1_encodings_sign_identically() {
        let (key, _) = dev_capsule_key_and_cert().unwrap();
        let pkcs8 = key.key.to_pkcs8_der().unwrap();
        let pkcs1 = key.key.to_pkcs1_der().unwrap();
        let from_pkcs8 = RsaPrivateKey::from_pkcs8_der(pkcs8.as_bytes()).unwrap();
        let from_pkcs1 = RsaPrivateKey::from_pkcs1_der(pkcs1.as_bytes()).unwrap();
        let from_der = RsaPrivateKey::from_pem_or_der(pkcs8.as_bytes()).unwrap();
        let sig = key.sign_pkcs1v15_sha256(b"hello");
        assert_eq!(sig.len(), key.modulus_len());
        for other in [from_pkcs8, from_pkcs1, from_der] {
            assert_eq!(other.sign_pkcs1v15_sha256(b"hello"), sig);
        }
    }

    #[test]
    fn rejects_weak_public_exponent_and_inconsistent_keys() {
        let (key, _) = dev_capsule_key_and_cert().unwrap();
        // e = 1 is refused.
        let weak = rsa::PrivateKey::from_components(
            key.key.n().as_ref().clone(),
            rsa::BoxedUint::one_with_precision(key.key.e().bits_precision()),
            key.key.d().clone(),
            key.key
                .primes()
                .iter()
                .map(|p| p.as_ref().clone())
                .collect(),
        );
        if let Ok(weak) = weak {
            let der = weak.to_pkcs1_der().unwrap();
            let err = RsaPrivateKey::from_pkcs1_der(der.as_bytes()).err().unwrap();
            assert!(
                err.contains("exponent") || err.contains("inconsistent"),
                "{err}"
            );
        }
        // Garbage is not a key.
        assert!(RsaPrivateKey::from_pem_or_der(b"not a key").is_err());
    }

    #[test]
    fn rejects_mismatched_cert_and_signing_key() {
        let (key, _) = dev_capsule_key_and_cert().unwrap();
        let other_cert = crabefi_efi_types::secure_boot::defaults::MICROSOFT_KEK_CA_2011;
        let err = key
            .sign_pkcs7_detached_sha256(other_cert, b"payload")
            .unwrap_err();
        assert!(err.contains("does not match"), "{err}");
        assert!(key.verify_matches_cert(other_cert).is_err());
    }

    #[test]
    fn validate_capsule_trust_cert_enforces_dev_key_policy() {
        let (_, dev_cert) = dev_capsule_key_and_cert().unwrap();
        validate_capsule_trust_cert_der(&dev_cert, true).unwrap();
        let err = validate_capsule_trust_cert_der(&dev_cert, false).unwrap_err();
        assert!(err.contains("dev-keys"), "{err}");
        // A real non-dev RSA-2048 certificate passes even when dev-keys is disabled.
        validate_capsule_trust_cert_der(
            crabefi_efi_types::secure_boot::defaults::MICROSOFT_KEK_CA_2011,
            false,
        )
        .unwrap();
        // Truncated or bare SEQUENCE bytes must be rejected.
        assert!(validate_capsule_trust_cert_der(&[0x30, 0x00], true).is_err());
        assert!(validate_capsule_trust_cert_der(&dev_cert[..64], true).is_err());
    }

    /// Every board's committed development certificate is the one
    /// [`dev_capsule_key_and_cert`] builds (`UPDATE_DEV_CERT=1` rewrites them).
    #[test]
    fn dev_capsule_cert_matches_board_fixtures() {
        let (_, cert_der) = dev_capsule_key_and_cert().unwrap();
        let boards = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../boards");
        let mut fixtures = Vec::new();
        for vendor in std::fs::read_dir(&boards).unwrap() {
            for board in std::fs::read_dir(vendor.unwrap().path())
                .into_iter()
                .flatten()
            {
                let fixture = board.unwrap().path().join("dev-capsule-cert.der");
                if fixture.is_file() {
                    fixtures.push(fixture);
                }
            }
        }
        for fixture in fixtures {
            if std::env::var_os("UPDATE_DEV_CERT").is_some() {
                std::fs::write(&fixture, &cert_der).unwrap();
            }
            let committed = std::fs::read(&fixture).unwrap();
            assert_eq!(
                committed,
                cert_der,
                "{} is out of sync with dev_capsule_key_and_cert()",
                fixture.display()
            );
        }
    }

    #[test]
    fn pem_and_der_key_and_cert_decoders_round_trip() {
        let (_, cert_der) = dev_capsule_key_and_cert().unwrap();
        let (_, pkcs1_der) = pem_rfc7468::decode_vec(DEV_CAPSULE_RSA2048_PEM.as_bytes()).unwrap();

        let from_pem = RsaPrivateKey::from_pem_or_der(DEV_CAPSULE_RSA2048_PEM.as_bytes()).unwrap();
        let from_der = RsaPrivateKey::from_pem_or_der(&pkcs1_der).unwrap();
        from_pem.verify_matches_cert(&cert_der).unwrap();
        from_der.verify_matches_cert(&cert_der).unwrap();

        let cert_pem =
            pem_rfc7468::encode_string("CERTIFICATE", pem_rfc7468::LineEnding::LF, &cert_der)
                .unwrap();
        assert_eq!(decode_cert_pem_or_der(&cert_der).unwrap(), cert_der);
        assert_eq!(
            decode_cert_pem_or_der(cert_pem.as_bytes()).unwrap(),
            cert_der
        );
        assert!(
            decode_cert_pem_or_der(DEV_CAPSULE_RSA2048_PEM.as_bytes())
                .unwrap_err()
                .contains("CERTIFICATE")
        );
    }
}
