//! Signature verification for root authentication: ECDSA P-384 with SHA-384.
//!
//! Field and scalar arithmetic, the complete point formulas, the on-curve key
//! check and the reductions mod n are RustCrypto's `p384`. Only the
//! `u1·G + u2·Q` sum is ours: verification handles public data alone, so a
//! plain variable-time Shamir ladder replaces the precomputed wNAF tables of
//! `p384::ecdsa::VerifyingKey::verify`. That roughly halves the code and
//! stack an early stage pays for the check.

use fstart_core::ffs::{Signature, SignatureKind, VerificationKey};

/// Error returned by signature verification.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VerifyError {
    /// Signature is invalid (verification failed).
    InvalidSignature,
    /// The key algorithm doesn't match the signature algorithm.
    AlgorithmMismatch,
    /// The requested algorithm feature is not compiled in.
    UnsupportedAlgorithm,
    /// The key material is malformed.
    InvalidKey,
}

/// Verify a signature over `message` using the given key.
///
/// # Errors
///
/// - `UnsupportedAlgorithm` if the key names no algorithm, or the algorithm's
///   feature isn't enabled.
/// - `AlgorithmMismatch` if the key and signature algorithms differ.
/// - `InvalidKey` if the key is not a point on the curve.
/// - `InvalidSignature` if the cryptographic verification fails.
pub fn verify_signature(
    message: &[u8],
    signature: &Signature,
    key: &VerificationKey,
) -> Result<(), VerifyError> {
    verify_signature_parts(&[message], signature, key)
}

/// Verify a message stored in disjoint byte ranges without allocating a copy.
/// FMP appends a separately stored monotonic count to the signed payload.
pub fn verify_signature_parts(
    parts: &[&[u8]],
    signature: &Signature,
    key: &VerificationKey,
) -> Result<(), VerifyError> {
    let key_kind = key
        .signature_kind()
        .ok_or(VerifyError::UnsupportedAlgorithm)?;
    if key_kind != signature.kind {
        return Err(VerifyError::AlgorithmMismatch);
    }
    match signature.kind {
        SignatureKind::EcdsaP384 => verify_ecdsa_p384(parts, &signature.bytes, &key.key),
    }
}

#[cfg(feature = "ecdsa-p384")]
fn verify_ecdsa_p384(
    parts: &[&[u8]],
    signature: &[u8; 96],
    key: &[u8; 96],
) -> Result<(), VerifyError> {
    use p384::elliptic_curve::Group;
    use p384::elliptic_curve::ff::PrimeField;
    use p384::elliptic_curve::ops::Reduce;
    use p384::elliptic_curve::point::AffineCoordinates;
    use p384::{AffinePoint, FieldBytes, ProjectivePoint, Scalar};
    use sha2::{Digest, Sha384};

    let bytes = |b: &[u8]| FieldBytes::try_from(b).expect("48-byte half");
    // Rejects coordinates >= p and points off the curve; the identity has no
    // affine coordinates, and P-384 has cofactor 1.
    let q: Option<AffinePoint> =
        AffinePoint::from_coordinates(&bytes(&key[..48]), &bytes(&key[48..])).into();
    let q = ProjectivePoint::from(q.ok_or(VerifyError::InvalidKey)?);
    // 1 <= r, s < n.
    let scalar = |b: &[u8]| {
        Option::<Scalar>::from(Scalar::from_repr(bytes(b))).filter(|s| !bool::from(s.is_zero()))
    };
    let (Some(r), Some(s)) = (scalar(&signature[..48]), scalar(&signature[48..])) else {
        return Err(VerifyError::InvalidSignature);
    };
    // SHA-384 is exactly as wide as n: no truncation, one conditional reduction.
    let mut digest = Sha384::new();
    for part in parts {
        digest.update(part);
    }
    let e = <Scalar as Reduce<FieldBytes>>::reduce(&digest.finalize());
    let w = Option::<Scalar>::from(s.invert_vartime()).ok_or(VerifyError::InvalidSignature)?;
    let (u1, u2) = ((e * w).to_repr(), (r * w).to_repr());

    let g = ProjectivePoint::GENERATOR;
    let gq = g + q;
    let mut sum = ProjectivePoint::IDENTITY;
    for (b1, b2) in u1.iter().zip(u2.iter()) {
        for bit in (0..8).rev() {
            sum = sum.double();
            // The formulas are complete: identity and equal operands need no
            // special case, so a degenerate key or u1, u2 cannot misfire.
            match ((b1 >> bit) & 1, (b2 >> bit) & 1) {
                (1, 1) => sum += gq,
                (1, 0) => sum += g,
                (0, 1) => sum += q,
                _ => {}
            }
        }
    }
    if bool::from(sum.is_identity()) {
        return Err(VerifyError::InvalidSignature);
    }
    if <Scalar as Reduce<FieldBytes>>::reduce(&sum.to_affine().x()) == r {
        Ok(())
    } else {
        Err(VerifyError::InvalidSignature)
    }
}

#[cfg(not(feature = "ecdsa-p384"))]
fn verify_ecdsa_p384(_: &[&[u8]], _: &[u8; 96], _: &[u8; 96]) -> Result<(), VerifyError> {
    Err(VerifyError::UnsupportedAlgorithm)
}

#[cfg(all(test, feature = "ecdsa-p384"))]
mod tests;
