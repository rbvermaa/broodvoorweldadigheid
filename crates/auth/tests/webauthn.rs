#![forbid(unsafe_code)]

//! The relying party checks of W3C WebAuthn Level 3 §7.1 (registration) and §7.2
//! (authentication), one test per step, against the fake authenticator.

use auth::webauthn::{
    self, Assertion, Ceremony, Error, NewPasskey, Pending, RelyingParty, SignedIn, StoredPasskey,
    User,
};
use jiff::{SignedDuration, Timestamp};
use proptest::prelude::*;
use serde_json::Value;
use testkit::FakeAuthenticator;
use testkit::webauthn::{Alg, BE, BS, ED, Tamper, UP, UV, cbor, encode};

const ORIGIN: &str = "https://bakery.test";
const HANDLE: &[u8] = b"an-opaque-handle-of-32-bytes-abc";

fn rp() -> RelyingParty {
    RelyingParty::from_public_url(ORIGIN, "Bakery").expect("rp")
}

fn now() -> Timestamp {
    "2026-10-25T00:58:00Z".parse().expect("timestamp")
}

fn fake() -> FakeAuthenticator {
    FakeAuthenticator::new("bakery.test", ORIGIN)
}

fn user() -> User<'static> {
    User {
        handle: HANDLE,
        name: "bas@bakery.test",
        display_name: "Bas",
    }
}

fn register_with(
    fake: &mut FakeAuthenticator,
    alg: Alg,
    tamper: &Tamper,
) -> Result<NewPasskey, Error> {
    let (options, pending) =
        webauthn::start_registration(&rp(), &user(), &[], now()).expect("options");
    let response = fake.create_with(&options, alg, tamper);
    webauthn::finish_registration(&rp(), pending, &response.to_string(), now())
}

fn registered(fake: &mut FakeAuthenticator, alg: Alg) -> StoredPasskey {
    let passkey = register_with(fake, alg, &Tamper::default()).expect("registered");
    StoredPasskey {
        credential_id: passkey.credential_id,
        public_key: passkey.public_key,
        sign_count: passkey.sign_count,
        backup_eligible: passkey.backup_eligible,
        user_handle: HANDLE.to_vec(),
    }
}

fn sign_in_with(
    fake: &mut FakeAuthenticator,
    stored: &StoredPasskey,
    tamper: &Tamper,
) -> Result<SignedIn, Error> {
    let (options, pending) = webauthn::start_sign_in(&rp(), now()).expect("options");
    let response = fake.get_with(&options, tamper);
    let assertion = Assertion::from_json(&response.to_string())?;
    webauthn::finish_sign_in(&rp(), pending, &assertion, stored, now())
}

fn tamper_register(tamper: Tamper) -> Result<NewPasskey, Error> {
    register_with(&mut fake(), Alg::Es256, &tamper)
}

fn tamper_sign_in(tamper: Tamper) -> Result<SignedIn, Error> {
    let mut fake = fake();
    let stored = registered(&mut fake, Alg::Es256);
    sign_in_with(&mut fake, &stored, &tamper)
}

mod options {
    use super::*;

    #[test]
    fn creation_options_ask_for_a_discoverable_verified_passkey_without_attestation() {
        let exclude = vec![vec![1, 2, 3]];
        let (options, pending) =
            webauthn::start_registration(&rp(), &user(), &exclude, now()).expect("options");
        assert_eq!(options["rp"]["id"], "bakery.test");
        assert_eq!(options["rp"]["name"], "Bakery");
        assert_eq!(options["user"]["id"], encode(HANDLE));
        assert_eq!(options["user"]["name"], "bas@bakery.test");
        assert_eq!(options["user"]["displayName"], "Bas");
        let algs: Vec<i64> = options["pubKeyCredParams"]
            .as_array()
            .expect("params")
            .iter()
            .map(|p| {
                assert_eq!(p["type"], "public-key");
                p["alg"].as_i64().expect("alg")
            })
            .collect();
        assert_eq!(algs, [-8, -7, -257]);
        assert_eq!(options["timeout"], 300_000);
        assert_eq!(options["excludeCredentials"][0]["id"], "AQID");
        assert_eq!(options["authenticatorSelection"]["residentKey"], "required");
        assert_eq!(
            options["authenticatorSelection"]["userVerification"],
            "required"
        );
        assert_eq!(options["attestation"], "none");
        assert_eq!(pending.ceremony(), Ceremony::Register);
        assert_eq!(pending.expires_at(), now() + SignedDuration::from_mins(5));
    }

    #[test]
    fn request_options_have_no_allow_list_and_require_verification() {
        let (options, pending) = webauthn::start_sign_in(&rp(), now()).expect("options");
        assert_eq!(options["rpId"], "bakery.test");
        assert_eq!(options["allowCredentials"], Value::Array(vec![]));
        assert_eq!(options["userVerification"], "required");
        assert_eq!(options["timeout"], 300_000);
        assert_eq!(pending.ceremony(), Ceremony::SignIn);
    }

    #[test]
    fn challenges_are_32_random_bytes_and_never_repeat() {
        let (a, _) = webauthn::start_sign_in(&rp(), now()).expect("options");
        let (b, _) = webauthn::start_sign_in(&rp(), now()).expect("options");
        let a = a["challenge"].as_str().expect("challenge");
        assert_eq!(a.len(), 43, "32 bytes in unpadded base64url");
        assert_ne!(a, b["challenge"].as_str().expect("challenge"));
    }

    #[test]
    fn user_handles_are_32_random_bytes() {
        let a = webauthn::new_user_handle().expect("handle");
        assert_eq!(a.len(), 32);
        assert_ne!(a, webauthn::new_user_handle().expect("handle"));
    }

    #[test]
    fn pending_challenges_survive_the_session_store() {
        let (_, pending) = webauthn::start_sign_in(&rp(), now()).expect("options");
        let stored = serde_json::to_string(&pending).expect("json");
        let back: Pending = serde_json::from_str(&stored).expect("json");
        assert_eq!(back, pending);
    }
}

/// §7.1, registering a new credential.
mod registration {
    use super::*;

    #[test]
    fn each_algorithm_registers() {
        for (alg, cose) in [(Alg::Es256, -7), (Alg::EdDsa, -8), (Alg::Rs256, -257)] {
            let mut fake = fake();
            let passkey = register_with(&mut fake, alg, &Tamper::default()).expect("registered");
            assert_eq!(passkey.alg, cose);
            assert_eq!(passkey.credential_id, fake.credential_id(0));
            assert_eq!(passkey.sign_count, 0);
            assert!(!passkey.backup_eligible && !passkey.backup_state);
            assert_eq!(passkey.transports, ["internal", "hybrid"]);
            assert_eq!(passkey.user_handle, HANDLE);
        }
    }

    #[test]
    fn synced_passkeys_store_backup_flags() {
        let passkey = register_with(&mut fake().synced(), Alg::Es256, &Tamper::default())
            .expect("registered");
        assert!(passkey.backup_eligible && passkey.backup_state);
    }

    #[test]
    fn step_3_the_credential_type_is_public_key() {
        let tamper = Tamper {
            kind: Some("password".into()),
            ..Tamper::default()
        };
        assert_eq!(tamper_register(tamper), Err(Error::CredentialType));
    }

    #[test]
    fn step_3_id_and_raw_id_agree() {
        let tamper = Tamper {
            raw_id: Some(vec![9; 16]),
            ..Tamper::default()
        };
        assert_eq!(tamper_register(tamper), Err(Error::IdMismatch));
    }

    #[test]
    fn step_3_malformed_json_and_base64_are_refused() {
        let (_, pending) =
            webauthn::start_registration(&rp(), &user(), &[], now()).expect("options");
        assert_eq!(
            webauthn::finish_registration(&rp(), pending.clone(), "{}", now()),
            Err(Error::Json)
        );
        let mut response = fake().create(
            &webauthn::start_registration(&rp(), &user(), &[], now())
                .expect("options")
                .0,
            Alg::Es256,
        );
        response["response"]["clientDataJSON"] = "not base64!".into();
        assert_eq!(
            webauthn::finish_registration(&rp(), pending, &response.to_string(), now()),
            Err(Error::Base64)
        );
    }

    #[test]
    fn step_5_client_data_must_be_utf8_json() {
        for raw in [vec![0xff, 0xfe], b"[1]".to_vec(), b"{\"type\":1}".to_vec()] {
            let tamper = Tamper {
                client_data: Some(raw),
                ..Tamper::default()
            };
            assert_eq!(tamper_register(tamper), Err(Error::ClientData));
        }
    }

    #[test]
    fn step_7_type_is_webauthn_create() {
        let tamper = Tamper {
            client_data_type: Some("webauthn.get".into()),
            ..Tamper::default()
        };
        assert_eq!(tamper_register(tamper), Err(Error::ClientDataType));
    }

    #[test]
    fn step_8_challenge_matches() {
        let tamper = Tamper {
            challenge: Some(encode(&[0; 32])),
            ..Tamper::default()
        };
        assert_eq!(tamper_register(tamper), Err(Error::ChallengeMismatch));
    }

    #[test]
    fn step_9_origin_matches_exactly() {
        for origin in [
            "https://evil.test",
            "https://bakery.test:443",
            "https://bakery.test/",
            "http://bakery.test",
            "https://sub.bakery.test",
        ] {
            let tamper = Tamper {
                origin: Some(origin.into()),
                ..Tamper::default()
            };
            assert_eq!(
                tamper_register(tamper),
                Err(Error::OriginMismatch),
                "{origin}"
            );
        }
    }

    #[test]
    fn step_10_cross_origin_is_refused() {
        let cross = Tamper {
            cross_origin: Some(true),
            ..Tamper::default()
        };
        assert_eq!(tamper_register(cross), Err(Error::CrossOrigin));
        let top = Tamper {
            top_origin: Some("https://evil.test".into()),
            ..Tamper::default()
        };
        assert_eq!(tamper_register(top), Err(Error::CrossOrigin));
    }

    #[test]
    fn step_10_cross_origin_may_be_absent() {
        let mut fake = fake();
        let (options, pending) =
            webauthn::start_registration(&rp(), &user(), &[], now()).expect("options");
        let raw = format!(
            r#"{{"type":"webauthn.create","challenge":"{}","origin":"{ORIGIN}"}}"#,
            options["challenge"].as_str().expect("challenge")
        );
        let tamper = Tamper {
            client_data: Some(raw.into_bytes()),
            ..Tamper::default()
        };
        let response = fake.create_with(&options, Alg::Es256, &tamper);
        webauthn::finish_registration(&rp(), pending, &response.to_string(), now())
            .expect("registered");
    }

    #[test]
    fn step_12_attestation_object_is_a_cbor_map_with_nothing_after_it() {
        let trailing = Tamper {
            attestation_trailing: vec![0],
            ..Tamper::default()
        };
        assert_eq!(tamper_register(trailing), Err(Error::TrailingBytes));
        let mut fake = fake();
        let (options, pending) =
            webauthn::start_registration(&rp(), &user(), &[], now()).expect("options");
        let mut response = fake.create(&options, Alg::Es256);
        response["response"]["attestationObject"] = encode(&[0x80]).into();
        assert_eq!(
            webauthn::finish_registration(&rp(), pending, &response.to_string(), now()),
            Err(Error::Cbor)
        );
    }

    #[test]
    fn step_12_any_attestation_format_counts_as_none() {
        let tamper = Tamper {
            fmt: Some("packed".into()),
            ..Tamper::default()
        };
        tamper_register(tamper).expect("attStmt is ignored");
    }

    #[test]
    fn step_13_rp_id_hash_matches() {
        let tamper = Tamper {
            rp_id: Some("evil.test".into()),
            ..Tamper::default()
        };
        assert_eq!(tamper_register(tamper), Err(Error::RpIdHash));
    }

    #[test]
    fn step_14_user_present() {
        let tamper = Tamper {
            clear_flags: UP,
            ..Tamper::default()
        };
        assert_eq!(tamper_register(tamper), Err(Error::UserNotPresent));
    }

    #[test]
    fn step_15_user_verified() {
        let tamper = Tamper {
            clear_flags: UV,
            ..Tamper::default()
        };
        assert_eq!(tamper_register(tamper), Err(Error::UserNotVerified));
    }

    #[test]
    fn step_16_backup_state_needs_backup_eligibility() {
        let tamper = Tamper {
            set_flags: BS,
            ..Tamper::default()
        };
        assert_eq!(
            tamper_register(tamper),
            Err(Error::BackupStateWithoutEligibility)
        );
        let eligible = Tamper {
            set_flags: BE,
            ..Tamper::default()
        };
        let passkey = tamper_register(eligible).expect("registered");
        assert!(passkey.backup_eligible && !passkey.backup_state);
    }

    #[test]
    fn step_20_only_cred_protect_is_accepted() {
        let extensions = |entries: &[(&str, i64)]| {
            let mut out = Vec::new();
            cbor::map_header(&mut out, entries.len() as u64);
            for (key, value) in entries {
                cbor::text(&mut out, key);
                cbor::int(&mut out, *value);
            }
            Tamper {
                set_flags: ED,
                trailing: out,
                ..Tamper::default()
            }
        };
        tamper_register(extensions(&[("credProtect", 2)])).expect("credProtect is harmless");
        tamper_register(extensions(&[])).expect("an empty map");
        assert_eq!(
            tamper_register(extensions(&[("credProtect", 9)])),
            Err(Error::Extensions)
        );
        assert_eq!(
            tamper_register(extensions(&[("hmac-secret", 1)])),
            Err(Error::Extensions)
        );
        assert_eq!(
            tamper_register(extensions(&[("credProtect", 2), ("minPinLength", 4)])),
            Err(Error::Extensions)
        );
        let not_a_map = Tamper {
            set_flags: ED,
            trailing: vec![0x01],
            ..Tamper::default()
        };
        assert_eq!(tamper_register(not_a_map), Err(Error::Cbor));
    }

    #[test]
    fn attestation_object_fields_have_their_types() {
        let mut fake = fake();
        let (options, _) =
            webauthn::start_registration(&rp(), &user(), &[], now()).expect("options");
        let good = fake.create(&options, Alg::Es256);
        let object = base64_decode(
            good["response"]["attestationObject"]
                .as_str()
                .expect("object"),
        );
        // {"fmt": "none", "attStmt": {}, "authData": h'..'} as the fake writes it.
        let auth_data_at = object.iter().position(|b| *b == 0x58).expect("byte string");
        let mut replaced = Vec::new();
        for (index, broken) in [
            // authData as text instead of bytes
            {
                let mut o = object.clone();
                o[auth_data_at] = 0x78;
                o
            },
            // a non-text key
            {
                let mut o = vec![0xa4, 0x01, 0x01];
                o.extend_from_slice(&object[1..]);
                o
            },
            // a key twice
            {
                let mut o = vec![0xa4, 0x63, b'f', b'm', b't', 0x64, b'n', b'o', b'n', b'e'];
                o.extend_from_slice(&object[1..]);
                o
            },
        ]
        .into_iter()
        .enumerate()
        {
            let (options, pending) =
                webauthn::start_registration(&rp(), &user(), &[], now()).expect("options");
            let mut response = fake.create(&options, Alg::Es256);
            response["response"]["attestationObject"] = encode(&broken).into();
            replaced.push((
                index,
                webauthn::finish_registration(&rp(), pending, &response.to_string(), now()),
            ));
        }
        for (index, result) in replaced {
            assert_eq!(result, Err(Error::Cbor), "case {index}");
        }
    }

    #[test]
    fn a_tagged_cose_key_is_refused() {
        let mut fake = fake();
        let (options, _) =
            webauthn::start_registration(&rp(), &user(), &[], now()).expect("options");
        fake.create(&options, Alg::EdDsa);
        let mut key = vec![0xd8, 0x18];
        cbor::map_header(&mut key, 4);
        for (label, value) in [(1, 1), (3, -8), (-1, 6)] {
            cbor::int(&mut key, label);
            cbor::int(&mut key, value);
        }
        cbor::int(&mut key, -2);
        cbor::bytes(&mut key, &[1; 32]);
        let tamper = Tamper {
            cose_key: Some(key),
            ..Tamper::default()
        };
        assert_eq!(tamper_register(tamper), Err(Error::Cbor));
    }

    #[test]
    fn attested_credential_data_is_required() {
        let tamper = Tamper {
            clear_flags: testkit::webauthn::AT,
            no_attested_data: true,
            ..Tamper::default()
        };
        assert_eq!(tamper_register(tamper), Err(Error::AttestedDataMissing));
        let flag_only = Tamper {
            clear_flags: testkit::webauthn::AT,
            ..Tamper::default()
        };
        assert_eq!(tamper_register(flag_only), Err(Error::TrailingBytes));
    }

    #[test]
    fn trailing_bytes_after_the_key_are_refused() {
        let tamper = Tamper {
            trailing: vec![0],
            ..Tamper::default()
        };
        assert_eq!(tamper_register(tamper), Err(Error::TrailingBytes));
    }

    #[test]
    fn step_23_credential_id_is_at_most_1023_bytes() {
        let long = vec![7; 1024];
        let tamper = Tamper {
            attested_id: Some(long.clone()),
            response_id: Some(long),
            ..Tamper::default()
        };
        assert_eq!(tamper_register(tamper), Err(Error::CredentialIdLength));
        let fits = vec![7; 1023];
        let tamper = Tamper {
            attested_id: Some(fits.clone()),
            response_id: Some(fits),
            ..Tamper::default()
        };
        assert_eq!(
            tamper_register(tamper).expect("fits").credential_id.len(),
            1023
        );
        let empty = Tamper {
            attested_id: Some(Vec::new()),
            response_id: Some(Vec::new()),
            ..Tamper::default()
        };
        assert_eq!(tamper_register(empty), Err(Error::CredentialIdLength));
    }

    #[test]
    fn the_credential_id_in_the_answer_matches_the_authenticator_data() {
        let tamper = Tamper {
            response_id: Some(vec![1; 16]),
            ..Tamper::default()
        };
        assert_eq!(tamper_register(tamper), Err(Error::CredentialIdMismatch));
    }

    fn with_key(key: Vec<u8>) -> Result<NewPasskey, Error> {
        tamper_register(Tamper {
            cose_key: Some(key),
            ..Tamper::default()
        })
    }

    fn cose(entries: &[(i64, Entry)]) -> Vec<u8> {
        let mut out = Vec::new();
        cbor::map_header(&mut out, entries.len() as u64);
        for (label, value) in entries {
            cbor::int(&mut out, *label);
            match value {
                Entry::Int(i) => cbor::int(&mut out, *i),
                Entry::Bytes(b) => cbor::bytes(&mut out, b),
            }
        }
        out
    }

    enum Entry {
        Int(i64),
        Bytes(Vec<u8>),
    }
    use Entry::{Bytes, Int};

    #[test]
    fn step_19_other_algorithms_and_key_types_are_refused() {
        let unsupported = |key| matches!(with_key(key), Err(Error::UnsupportedKey(_)));
        // ES384
        assert!(unsupported(cose(&[
            (1, Int(2)),
            (3, Int(-35)),
            (-1, Int(2)),
            (-2, Bytes(vec![1; 48])),
            (-3, Bytes(vec![1; 48]))
        ])));
        // ES256 on P-384, wrong key type, short coordinate, missing y
        assert!(unsupported(cose(&[
            (1, Int(2)),
            (3, Int(-7)),
            (-1, Int(2)),
            (-2, Bytes(vec![1; 32])),
            (-3, Bytes(vec![1; 32]))
        ])));
        assert!(unsupported(cose(&[
            (1, Int(1)),
            (3, Int(-7)),
            (-1, Int(1)),
            (-2, Bytes(vec![1; 32])),
            (-3, Bytes(vec![1; 32]))
        ])));
        assert!(unsupported(cose(&[
            (1, Int(2)),
            (3, Int(-7)),
            (-1, Int(1)),
            (-2, Bytes(vec![1; 31])),
            (-3, Bytes(vec![1; 32]))
        ])));
        assert!(unsupported(cose(&[
            (1, Int(2)),
            (3, Int(-7)),
            (-1, Int(1)),
            (-2, Bytes(vec![1; 32]))
        ])));
        // Ed448, short Ed25519 key
        assert!(unsupported(cose(&[
            (1, Int(1)),
            (3, Int(-8)),
            (-1, Int(7)),
            (-2, Bytes(vec![1; 57]))
        ])));
        assert!(unsupported(cose(&[
            (1, Int(1)),
            (3, Int(-8)),
            (-1, Int(6)),
            (-2, Bytes(vec![1; 31]))
        ])));
        // RS256 with a 1024-bit modulus, a leading zero, a huge exponent
        assert!(unsupported(cose(&[
            (1, Int(3)),
            (3, Int(-257)),
            (-1, Bytes(vec![1; 128])),
            (-2, Bytes(vec![1, 0, 1]))
        ])));
        let mut zero = vec![1; 256];
        zero[0] = 0;
        assert!(unsupported(cose(&[
            (1, Int(3)),
            (3, Int(-257)),
            (-1, Bytes(zero)),
            (-2, Bytes(vec![1, 0, 1]))
        ])));
        assert!(unsupported(cose(&[
            (1, Int(3)),
            (3, Int(-257)),
            (-1, Bytes(vec![0xc1; 256])),
            (-2, Bytes(vec![1; 5]))
        ])));
        // A modulus short of 2048 bits, an exponent of 1, an even exponent
        let mut short = vec![0xc1; 256];
        short[0] = 0x7f;
        for (n, e) in [
            (short, vec![1, 0, 1]),
            (vec![0xc1; 256], vec![1]),
            (vec![0xc1; 256], vec![1, 0, 0]),
        ] {
            assert!(unsupported(cose(&[
                (1, Int(3)),
                (3, Int(-257)),
                (-1, Bytes(n)),
                (-2, Bytes(e))
            ])));
        }
        // PS256, no alg, no kty, a label twice
        assert!(unsupported(cose(&[
            (1, Int(3)),
            (3, Int(-37)),
            (-1, Bytes(vec![1; 256])),
            (-2, Bytes(vec![1, 0, 1]))
        ])));
        assert!(unsupported(cose(&[
            (1, Int(1)),
            (-1, Int(6)),
            (-2, Bytes(vec![1; 32]))
        ])));
        assert!(unsupported(cose(&[
            (3, Int(-8)),
            (-1, Int(6)),
            (-2, Bytes(vec![1; 32]))
        ])));
        assert!(unsupported(cose(&[
            (1, Int(1)),
            (3, Int(-8)),
            (-1, Int(6)),
            (-2, Bytes(vec![1; 32])),
            (-2, Bytes(vec![2; 32]))
        ])));
    }

    #[test]
    fn a_key_that_is_not_a_map_is_malformed() {
        assert_eq!(with_key(vec![0x01]), Err(Error::Cbor));
    }

    #[test]
    fn a_challenge_is_for_one_ceremony_only() {
        let mut fake = fake();
        let (options, _) =
            webauthn::start_registration(&rp(), &user(), &[], now()).expect("options");
        let (_, sign_in) = webauthn::start_sign_in(&rp(), now()).expect("options");
        let response = fake.create(&options, Alg::Es256);
        assert_eq!(
            webauthn::finish_registration(&rp(), sign_in, &response.to_string(), now()),
            Err(Error::WrongCeremony)
        );
    }

    #[test]
    fn a_challenge_expires_after_5_minutes() {
        let mut fake = fake();
        let (options, pending) =
            webauthn::start_registration(&rp(), &user(), &[], now()).expect("options");
        let response = fake.create(&options, Alg::Es256).to_string();
        let almost = now() + SignedDuration::from_secs(299);
        webauthn::finish_registration(&rp(), pending.clone(), &response, almost).expect("in time");
        let late = now() + SignedDuration::from_mins(5);
        assert_eq!(
            webauthn::finish_registration(&rp(), pending, &response, late),
            Err(Error::ChallengeExpired)
        );
    }
}

/// §7.2, verifying an authentication assertion.
mod sign_in {
    use super::*;

    #[test]
    fn each_algorithm_signs_in_and_the_counter_goes_up() {
        for alg in [Alg::Es256, Alg::EdDsa, Alg::Rs256] {
            let mut fake = fake();
            let mut stored = registered(&mut fake, alg);
            let first = sign_in_with(&mut fake, &stored, &Tamper::default()).expect("signed in");
            assert_eq!(
                first,
                SignedIn {
                    sign_count: 1,
                    backup_state: false
                }
            );
            stored.sign_count = first.sign_count;
            let second = sign_in_with(&mut fake, &stored, &Tamper::default()).expect("signed in");
            assert_eq!(second.sign_count, 2);
        }
    }

    #[test]
    fn synced_passkeys_keep_a_zero_counter() {
        let mut fake = fake().synced();
        let stored = registered(&mut fake, Alg::Es256);
        assert!(stored.backup_eligible);
        for _ in 0..2 {
            let signed = sign_in_with(&mut fake, &stored, &Tamper::default()).expect("0 after 0");
            assert_eq!(
                signed,
                SignedIn {
                    sign_count: 0,
                    backup_state: true
                }
            );
        }
    }

    #[test]
    fn step_3_the_credential_type_is_public_key() {
        let tamper = Tamper {
            kind: Some("password".into()),
            ..Tamper::default()
        };
        assert_eq!(tamper_sign_in(tamper), Err(Error::CredentialType));
    }

    #[test]
    fn step_3_id_and_raw_id_agree() {
        let tamper = Tamper {
            raw_id: Some(vec![9; 16]),
            ..Tamper::default()
        };
        assert_eq!(tamper_sign_in(tamper), Err(Error::IdMismatch));
    }

    #[test]
    fn step_5_the_assertion_names_the_stored_credential() {
        let mut fake = fake();
        let stored = registered(&mut fake, Alg::Es256);
        let other = StoredPasskey {
            credential_id: vec![1; 16],
            ..stored
        };
        assert_eq!(
            sign_in_with(&mut fake, &other, &Tamper::default()),
            Err(Error::WrongCredential)
        );
    }

    #[test]
    fn step_6_the_user_handle_is_required() {
        for handle in [None, Some(Vec::new())] {
            let tamper = Tamper {
                user_handle: Some(handle),
                ..Tamper::default()
            };
            assert_eq!(tamper_sign_in(tamper), Err(Error::UserHandleMissing));
        }
    }

    #[test]
    fn step_6_the_credential_belongs_to_the_user_handle() {
        let tamper = Tamper {
            user_handle: Some(Some(b"someone-else".to_vec())),
            ..Tamper::default()
        };
        assert_eq!(tamper_sign_in(tamper), Err(Error::UserHandleMismatch));
    }

    #[test]
    fn step_9_client_data_must_be_utf8_json() {
        let tamper = Tamper {
            client_data: Some(vec![0xc3, 0x28]),
            ..Tamper::default()
        };
        assert_eq!(tamper_sign_in(tamper), Err(Error::ClientData));
    }

    #[test]
    fn step_11_type_is_webauthn_get() {
        let tamper = Tamper {
            client_data_type: Some("webauthn.create".into()),
            ..Tamper::default()
        };
        assert_eq!(tamper_sign_in(tamper), Err(Error::ClientDataType));
    }

    #[test]
    fn step_12_challenge_matches() {
        let tamper = Tamper {
            challenge: Some(encode(&[0; 32])),
            ..Tamper::default()
        };
        assert_eq!(tamper_sign_in(tamper), Err(Error::ChallengeMismatch));
    }

    #[test]
    fn step_13_origin_matches() {
        let tamper = Tamper {
            origin: Some("https://bakery.test.evil.test".into()),
            ..Tamper::default()
        };
        assert_eq!(tamper_sign_in(tamper), Err(Error::OriginMismatch));
    }

    #[test]
    fn step_14_cross_origin_is_refused() {
        let tamper = Tamper {
            cross_origin: Some(true),
            ..Tamper::default()
        };
        assert_eq!(tamper_sign_in(tamper), Err(Error::CrossOrigin));
        let top = Tamper {
            top_origin: Some(ORIGIN.into()),
            ..Tamper::default()
        };
        assert_eq!(tamper_sign_in(top), Err(Error::CrossOrigin));
    }

    #[test]
    fn step_15_rp_id_hash_matches() {
        let tamper = Tamper {
            rp_id: Some("test".into()),
            ..Tamper::default()
        };
        assert_eq!(tamper_sign_in(tamper), Err(Error::RpIdHash));
    }

    #[test]
    fn step_16_user_present() {
        let tamper = Tamper {
            clear_flags: UP,
            ..Tamper::default()
        };
        assert_eq!(tamper_sign_in(tamper), Err(Error::UserNotPresent));
    }

    #[test]
    fn step_17_user_verified() {
        let tamper = Tamper {
            clear_flags: UV,
            ..Tamper::default()
        };
        assert_eq!(tamper_sign_in(tamper), Err(Error::UserNotVerified));
    }

    #[test]
    fn step_18_backup_state_needs_backup_eligibility() {
        let tamper = Tamper {
            set_flags: BS,
            ..Tamper::default()
        };
        assert_eq!(
            tamper_sign_in(tamper),
            Err(Error::BackupStateWithoutEligibility)
        );
    }

    #[test]
    fn step_18_backup_eligibility_never_changes() {
        let gained = Tamper {
            set_flags: BE,
            ..Tamper::default()
        };
        assert_eq!(tamper_sign_in(gained), Err(Error::BackupEligibilityChanged));
        let mut fake = fake().synced();
        let stored = registered(&mut fake, Alg::Es256);
        let lost = Tamper {
            clear_flags: BE | BS,
            ..Tamper::default()
        };
        assert_eq!(
            sign_in_with(&mut fake, &stored, &lost),
            Err(Error::BackupEligibilityChanged)
        );
    }

    #[test]
    fn step_18_backup_state_may_change() {
        let mut fake = fake().synced();
        let stored = registered(&mut fake, Alg::Es256);
        let unsynced = Tamper {
            clear_flags: BS,
            ..Tamper::default()
        };
        let signed = sign_in_with(&mut fake, &stored, &unsynced).expect("signed in");
        assert!(!signed.backup_state);
    }

    #[test]
    fn step_19_extensions_are_refused() {
        let tamper = Tamper {
            set_flags: ED,
            trailing: vec![0xa0],
            ..Tamper::default()
        };
        assert_eq!(tamper_sign_in(tamper), Err(Error::Extensions));
    }

    #[test]
    fn attested_credential_data_is_refused() {
        let tamper = Tamper {
            attested_on_get: true,
            ..Tamper::default()
        };
        assert_eq!(tamper_sign_in(tamper), Err(Error::AttestedDataOnSignIn));
    }

    #[test]
    fn trailing_bytes_are_refused() {
        let tamper = Tamper {
            trailing: vec![0],
            ..Tamper::default()
        };
        assert_eq!(tamper_sign_in(tamper), Err(Error::TrailingBytes));
    }

    #[test]
    fn step_21_the_signature_verifies() {
        for alg in [Alg::Es256, Alg::EdDsa, Alg::Rs256] {
            let mut fake = fake();
            let stored = registered(&mut fake, alg);
            let tamper = Tamper {
                bad_signature: true,
                ..Tamper::default()
            };
            assert_eq!(
                sign_in_with(&mut fake, &stored, &tamper),
                Err(Error::BadSignature)
            );
        }
    }

    #[test]
    fn step_21_the_signature_covers_the_client_data() {
        let mut fake = fake();
        let stored = registered(&mut fake, Alg::Es256);
        let (options, pending) = webauthn::start_sign_in(&rp(), now()).expect("options");
        // Valid client data for this challenge, but not the bytes that were signed.
        let other = format!(
            r#"{{"type":"webauthn.get","challenge":"{}","origin":"{ORIGIN}","crossOrigin":false,"x":1}}"#,
            options["challenge"].as_str().expect("challenge")
        );
        let tamper = Tamper {
            unsigned_client_data: Some(other.into_bytes()),
            ..Tamper::default()
        };
        let assertion =
            Assertion::from_json(&fake.get_with(&options, &tamper).to_string()).expect("parsed");
        assert_eq!(
            webauthn::finish_sign_in(&rp(), pending, &assertion, &stored, now()),
            Err(Error::BadSignature)
        );
    }

    #[test]
    fn step_21_another_passkeys_signature_does_not_verify() {
        let mut fake = fake();
        let stored = registered(&mut fake, Alg::Es256);
        registered(&mut fake, Alg::Es256);
        let tamper = Tamper {
            response_id: Some(stored.credential_id.clone()),
            ..Tamper::default()
        };
        assert_eq!(
            sign_in_with(&mut fake, &stored, &tamper),
            Err(Error::BadSignature)
        );
    }

    #[test]
    fn step_22_the_counter_never_goes_back_or_stands_still() {
        let mut fake = fake();
        let mut stored = registered(&mut fake, Alg::Es256);
        stored.sign_count = 5;
        for count in [0, 4, 5] {
            let tamper = Tamper {
                sign_count: Some(count),
                ..Tamper::default()
            };
            assert_eq!(
                sign_in_with(&mut fake, &stored, &tamper),
                Err(Error::SignCount),
                "{count}"
            );
        }
        let tamper = Tamper {
            sign_count: Some(6),
            ..Tamper::default()
        };
        assert_eq!(
            sign_in_with(&mut fake, &stored, &tamper)
                .expect("up")
                .sign_count,
            6
        );
        stored.sign_count = 0;
        let tamper = Tamper {
            sign_count: Some(0),
            ..Tamper::default()
        };
        assert_eq!(
            sign_in_with(&mut fake, &stored, &tamper)
                .expect("0 after 0")
                .sign_count,
            0
        );
    }

    #[test]
    fn a_registration_challenge_cannot_sign_in() {
        let mut fake = fake();
        let stored = registered(&mut fake, Alg::Es256);
        let (_, register) =
            webauthn::start_registration(&rp(), &user(), &[], now()).expect("options");
        let (options, _) = webauthn::start_sign_in(&rp(), now()).expect("options");
        let assertion = Assertion::from_json(&fake.get(&options).to_string()).expect("parsed");
        assert_eq!(
            webauthn::finish_sign_in(&rp(), register, &assertion, &stored, now()),
            Err(Error::WrongCeremony)
        );
    }

    #[test]
    fn a_sign_in_challenge_expires_after_5_minutes() {
        let mut fake = fake();
        let stored = registered(&mut fake, Alg::Es256);
        let (options, pending) = webauthn::start_sign_in(&rp(), now()).expect("options");
        let assertion = Assertion::from_json(&fake.get(&options).to_string()).expect("parsed");
        let late = now() + SignedDuration::from_mins(5);
        assert_eq!(
            webauthn::finish_sign_in(&rp(), pending.clone(), &assertion, &stored, late),
            Err(Error::ChallengeExpired)
        );
        let in_time = now() + SignedDuration::from_secs(299);
        webauthn::finish_sign_in(&rp(), pending, &assertion, &stored, in_time).expect("in time");
    }

    #[test]
    fn exposes_what_the_server_looks_up() {
        let mut fake = fake();
        registered(&mut fake, Alg::EdDsa);
        let (options, _) = webauthn::start_sign_in(&rp(), now()).expect("options");
        let assertion = Assertion::from_json(&fake.get(&options).to_string()).expect("parsed");
        assert_eq!(assertion.credential_id(), fake.credential_id(0));
        assert_eq!(assertion.user_handle(), Some(HANDLE));
    }

    #[test]
    fn a_stored_key_with_bytes_after_it_is_refused() {
        let mut fake = fake();
        let mut stored = registered(&mut fake, Alg::Es256);
        stored.public_key.push(0);
        assert_eq!(
            sign_in_with(&mut fake, &stored, &Tamper::default()),
            Err(Error::TrailingBytes)
        );
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    #[test]
    fn junk_answers_never_panic_and_never_pass(bytes in proptest::collection::vec(any::<u8>(), 0..300)) {
        let text = String::from_utf8_lossy(&bytes);
        let (_, pending) = webauthn::start_registration(&rp(), &user(), &[], now()).expect("options");
        prop_assert!(webauthn::finish_registration(&rp(), pending, &text, now()).is_err());
        prop_assert!(Assertion::from_json(&text).is_err());
    }

    #[test]
    fn a_counter_changed_after_signing_fails_on_the_signature(byte in 33_usize..37, bit in 0_u8..8) {
        let mut fake = fake();
        let stored = registered(&mut fake, Alg::EdDsa);
        let (options, pending) = webauthn::start_sign_in(&rp(), now()).expect("options");
        let mut response = fake.get(&options);
        let mut data = base64_decode(response["response"]["authenticatorData"].as_str().expect("data"));
        data[byte] ^= 1 << bit;
        response["response"]["authenticatorData"] = encode(&data).into();
        let assertion = Assertion::from_json(&response.to_string()).expect("parsed");
        prop_assert_eq!(
            webauthn::finish_sign_in(&rp(), pending, &assertion, &stored, now()),
            Err(Error::BadSignature)
        );
    }

    #[test]
    fn any_flipped_bit_in_signed_data_fails(position in 0_usize..37, bit in 0_u8..8) {
        let mut fake = fake();
        let stored = registered(&mut fake, Alg::EdDsa);
        let (options, pending) = webauthn::start_sign_in(&rp(), now()).expect("options");
        let mut response = fake.get(&options);
        let data = response["response"]["authenticatorData"].as_str().expect("data");
        let mut data = base64_decode(data);
        data[position] ^= 1 << bit;
        response["response"]["authenticatorData"] = encode(&data).into();
        let assertion = Assertion::from_json(&response.to_string()).expect("parsed");
        prop_assert!(webauthn::finish_sign_in(&rp(), pending, &assertion, &stored, now()).is_err());
    }

    #[test]
    fn junk_authenticator_data_never_panics(data in proptest::collection::vec(any::<u8>(), 0..200)) {
        let mut fake = fake();
        let stored = registered(&mut fake, Alg::Es256);
        let (options, pending) = webauthn::start_sign_in(&rp(), now()).expect("options");
        let mut response = fake.get(&options);
        response["response"]["authenticatorData"] = encode(&data).into();
        let assertion = Assertion::from_json(&response.to_string()).expect("parsed");
        prop_assert!(webauthn::finish_sign_in(&rp(), pending, &assertion, &stored, now()).is_err());
    }

    #[test]
    fn junk_attestation_objects_never_panic(object in proptest::collection::vec(any::<u8>(), 0..200)) {
        let mut fake = fake();
        let (options, pending) = webauthn::start_registration(&rp(), &user(), &[], now()).expect("options");
        let mut response = fake.create(&options, Alg::Es256);
        response["response"]["attestationObject"] = encode(&object).into();
        prop_assert!(webauthn::finish_registration(&rp(), pending, &response.to_string(), now()).is_err());
    }
}

fn base64_decode(text: &str) -> Vec<u8> {
    use base64::Engine;
    base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(text)
        .expect("base64url")
}

#[test]
fn a_registration_challenge_without_its_user_handle_is_refused() {
    let mut fake = fake();
    let (options, pending) =
        webauthn::start_registration(&rp(), &user(), &[], now()).expect("options");
    let mut stored = serde_json::to_value(&pending).expect("json");
    stored
        .as_object_mut()
        .expect("object")
        .remove("user_handle");
    let stripped: Pending = serde_json::from_value(stored).expect("json");
    let response = fake.create(&options, Alg::Es256);
    assert_eq!(
        webauthn::finish_registration(&rp(), stripped, &response.to_string(), now()),
        Err(Error::WrongCeremony)
    );
}
