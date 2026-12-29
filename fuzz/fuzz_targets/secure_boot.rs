//! Untrusted Secure Boot key inputs (DER/PEM X.509 certificates, `.esl`
//! signature lists, and `.auth` signed updates): `SecureBoot::variables`
//! never panics across PK, KEK/db (verified), and dbx (unverified) paths.
#![no_main]

use fstart_image_build::secure_boot::{Keys, SecureBoot};
use libfuzzer_sys::fuzz_target;
use std::sync::OnceLock;

fn default_pk() -> &'static [u8] {
    static PK: OnceLock<Vec<u8>> = OnceLock::new();
    PK.get_or_init(|| {
        let vars = SecureBoot {
            enforce: true,
            keys: None,
        }
        .variables()
        .expect("default Secure Boot variables");
        vars.into_iter()
            .find(|v| v.name == "PK")
            .expect("default PK")
            .data
    })
}

fn check(sb: SecureBoot) {
    if let Ok(vars) = sb.variables() {
        let enable = vars
            .iter()
            .find(|v| v.name == "SecureBootEnable")
            .expect("SecureBootEnable variable");
        assert_eq!(enable.data, [u8::from(sb.enforce)]);
    }
}

fuzz_target!(|data: &[u8]| {
    // Exercise PK parsing, single-certificate check, and RSA usability check.
    check(SecureBoot {
        enforce: true,
        keys: Some(Keys {
            pk: data.to_vec(),
            ..Default::default()
        }),
    });

    // With a valid PK, reach KEK (verified = true) and dbx (verified = false).
    let pk = default_pk().to_vec();
    check(SecureBoot {
        enforce: false,
        keys: Some(Keys {
            pk: pk.clone(),
            dbx: vec![data.to_vec()],
            ..Default::default()
        }),
    });
    check(SecureBoot {
        enforce: true,
        keys: Some(Keys {
            pk,
            kek: vec![data.to_vec()],
            ..Default::default()
        }),
    });
});
