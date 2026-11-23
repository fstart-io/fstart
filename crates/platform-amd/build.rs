//! Build-script shim for `fstart-platform-amd`.
//!
//! Validates and forwards the production capsule trust certificate an A/B RW
//! unit was given (`host::CAPSULE_TRUST_CERT_ENV`) using `crabefi-pkcs7`.

fn main() {
    capsule_trust_cert();
}

/// Forward the production capsule trust certificate an A/B RW unit was
/// given (`host::CAPSULE_TRUST_CERT_ENV`), after validating it with
/// `crabefi-pkcs7`.
fn capsule_trust_cert() {
    println!("cargo:rustc-check-cfg=cfg(fstart_amd_capsule_trust_cert)");
    println!("cargo:rerun-if-env-changed=FSTART_CAPSULE_TRUST_CERT");
    let Ok(cert) = std::env::var("FSTART_CAPSULE_TRUST_CERT") else {
        return;
    };
    println!("cargo:rerun-if-changed={cert}");
    let der = std::fs::read(&cert).unwrap_or_else(|e| panic!("capsule trust cert {cert}: {e}"));
    let parsed = crabefi_pkcs7::x509::Certificate::parse(&der)
        .unwrap_or_else(|_| panic!("capsule trust cert {cert}: not a valid DER X.509 certificate"));
    let sha256_rsa = crabefi_pkcs7::x509::AlgorithmIdentifier::parse(parsed.signature_algorithm)
        .is_ok_and(|alg| alg.is(crabefi_pkcs7::oid::SHA256_WITH_RSA_ENCRYPTION));
    if !sha256_rsa {
        panic!("capsule trust cert {cert}: must be signed with sha256WithRSAEncryption");
    }
    let key = parsed.rsa_public_key().unwrap_or_else(|_| {
        panic!("capsule trust cert {cert}: does not contain a valid RSA public key")
    });
    if !key.is_well_formed() || key.modulus_bits() > 4096 {
        panic!("capsule trust cert {cert}: RSA public key is malformed or exceeds 4096 bits");
    }
    println!("cargo:rustc-env=FSTART_CAPSULE_TRUST_CERT={cert}");
    println!("cargo:rustc-cfg=fstart_amd_capsule_trust_cert");
}
