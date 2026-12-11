extern crate std;

use super::*;
use p384::ecdsa::signature::{Signer, Verifier};
use std::{vec, vec::Vec};
use wycheproof::TestResult;
use wycheproof::ecdsa::{TestName, TestSet};

fn verify(message: &[u8], signature: &[u8], point: &[u8]) -> bool {
    let (Ok(signature), Ok(point)) = (signature.try_into(), point.try_into()) else {
        return false;
    };
    verify_signature(
        message,
        &Signature::ecdsa_p384(0, signature),
        &VerificationKey::ecdsa_p384(0, point),
    )
    .is_ok()
}

/// Run one Wycheproof set; `raw` turns a test's signature into `r || s`, or
/// `None` where its encoding alone makes it invalid.
fn wycheproof(name: TestName, raw: impl Fn(&[u8]) -> Option<Vec<u8>>) {
    let set = TestSet::load(name).unwrap();
    let mut checked = 0;
    for group in set.test_groups {
        // SEC1 uncompressed: 0x04 || x || y.
        assert_eq!(group.key.key[0], 4);
        let point = &group.key.key[1..];
        for test in group.tests {
            let accepted = raw(&test.sig).is_some_and(|sig| verify(&test.msg, &sig, point));
            match test.result {
                TestResult::Valid => assert!(accepted, "tcId {}: {}", test.tc_id, test.comment),
                TestResult::Invalid => assert!(!accepted, "tcId {}: {}", test.tc_id, test.comment),
                TestResult::Acceptable => {}
            }
            checked += 1;
        }
    }
    assert!(checked > 200, "only {checked} vectors");
}

#[test]
fn wycheproof_p1363() {
    wycheproof(TestName::EcdsaSecp384r1Sha384P1363, |sig| {
        Some(sig.to_vec())
    });
}

#[test]
fn wycheproof_der() {
    // The DER set carries further arithmetic edge cases; RustCrypto's strict
    // DER parser only unwraps them into the fixed-width form the root carries.
    wycheproof(TestName::EcdsaSecp384r1Sha384, |sig| {
        p384::ecdsa::Signature::from_der(sig)
            .ok()
            .map(|sig| sig.to_bytes().to_vec())
    });
}

/// SplitMix64: a reproducible stream without another dependency.
struct Stream(u64);

impl Stream {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    fn fill(&mut self, out: &mut [u8]) {
        for b in out {
            *b = self.next() as u8;
        }
    }

    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }
}

/// RustCrypto's `VerifyingKey::verify` is the reference: on genuine
/// signatures and on single-bit and structural corruptions of signature, key
/// and message, both verifiers must agree.
#[test]
fn agrees_with_rustcrypto_verify() {
    let mut stream = Stream(0x05ee_d384);
    let mut accepted = 0;
    for round in 0..256 {
        let mut secret = [0; 48];
        stream.fill(&mut secret);
        let Ok(signing) = p384::ecdsa::SigningKey::from_slice(&secret) else {
            continue;
        };
        let point = signing.verifying_key().to_sec1_point(false);
        let point: [u8; 96] = point.as_bytes()[1..].try_into().unwrap();
        let mut message = vec![0; stream.below(600)];
        stream.fill(&mut message);
        let signature: p384::ecdsa::Signature = signing.sign(&message);
        let signature: [u8; 96] = signature.to_bytes().into();

        let (mut sig, mut key, mut msg) = (signature, point, message.clone());
        match round % 8 {
            0 => {}
            1 => sig[stream.below(96)] ^= 1 << stream.below(8),
            2 => key[stream.below(96)] ^= 1 << stream.below(8),
            3 if !msg.is_empty() => {
                let at = stream.below(msg.len());
                msg[at] ^= 1 << stream.below(8);
            }
            // r and s swapped.
            4 => {
                sig = [&signature[48..], &signature[..48]]
                    .concat()
                    .try_into()
                    .unwrap()
            }
            // (r, n - s) is the other valid signature for the same nonce.
            5 => {
                let s = p384::ecdsa::Signature::from_bytes(&signature.into()).unwrap();
                let flipped =
                    p384::ecdsa::Signature::from_scalars(s.r(), -*s.s().as_ref()).unwrap();
                sig = flipped.to_bytes().into();
            }
            // Another key's point.
            6 => {
                let other =
                    p384::ecdsa::SigningKey::from_slice(&[(round as u8 & 0x7f) | 1; 48]).unwrap();
                key = other.verifying_key().to_sec1_point(false).as_bytes()[1..]
                    .try_into()
                    .unwrap();
            }
            _ => stream.fill(&mut sig),
        }

        let ours = verify(&msg, &sig, &key);
        let mut sec1 = [4; 97];
        sec1[1..].copy_from_slice(&key);
        let reference = p384::ecdsa::VerifyingKey::from_sec1_bytes(&sec1)
            .ok()
            .zip(p384::ecdsa::Signature::from_slice(&sig).ok())
            .is_some_and(|(key, sig)| key.verify(&msg, &sig).is_ok());
        assert_eq!(ours, reference, "round {round}");
        accepted += usize::from(ours);
    }
    assert!(accepted >= 64, "only {accepted} accepted");
}

#[test]
fn rejects_wrong_algorithm_and_unassigned_keys() {
    let mut key = VerificationKey::ecdsa_p384(0, [0; 96]);
    let signature = Signature::ecdsa_p384(0, [0; 96]);
    assert_eq!(
        verify_signature(b"", &signature, &key),
        Err(VerifyError::InvalidKey)
    );
    for algorithm in [0, 1, 3, 0xff] {
        key.algorithm = algorithm;
        assert_eq!(
            verify_signature(b"", &signature, &key),
            Err(VerifyError::UnsupportedAlgorithm)
        );
    }
}
