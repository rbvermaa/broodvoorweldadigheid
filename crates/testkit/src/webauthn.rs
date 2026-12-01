//! A software authenticator for passkey tests: it answers the options JSON the server
//! gives the browser with what `PublicKeyCredential.toJSON()` would send back, signed
//! with ring. [`Tamper`] breaks one thing at a time.

use base64::Engine;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use ring::digest::{SHA256, digest};
use ring::rand::{SecureRandom, SystemRandom};
use ring::rsa::PublicKeyComponents;
use ring::signature::{
    ECDSA_P256_SHA256_ASN1_SIGNING, EcdsaKeyPair, Ed25519KeyPair, KeyPair, RSA_PKCS1_SHA256,
    RsaKeyPair,
};
use serde_json::{Value, json};

use crate::webauthn_keys::RSA_KEY;

pub const UP: u8 = 0x01;
pub const UV: u8 = 0x04;
pub const BE: u8 = 0x08;
pub const BS: u8 = 0x10;
pub const AT: u8 = 0x40;
pub const ED: u8 = 0x80;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Alg {
    Es256,
    EdDsa,
    Rs256,
}

/// One thing to break in the next answer. `None` and empty fields leave it alone.
#[derive(Debug, Clone, Default)]
pub struct Tamper {
    pub client_data_type: Option<String>,
    pub challenge: Option<String>,
    pub origin: Option<String>,
    pub cross_origin: Option<bool>,
    pub top_origin: Option<String>,
    /// Sent instead of the clientDataJSON, still signed.
    pub client_data: Option<Vec<u8>>,
    /// Sent instead of the clientDataJSON that was signed.
    pub unsigned_client_data: Option<Vec<u8>>,
    /// Hash this RP ID into the authenticator data instead of the one in the options.
    pub rp_id: Option<String>,
    pub clear_flags: u8,
    pub set_flags: u8,
    pub sign_count: Option<u32>,
    /// Appended to the authenticator data, still signed.
    pub trailing: Vec<u8>,
    /// Appended to the attestation object.
    pub attestation_trailing: Vec<u8>,
    /// Leaves the attested credential data out of a registration.
    pub no_attested_data: bool,
    /// Puts attested credential data into a sign-in.
    pub attested_on_get: bool,
    pub cose_key: Option<Vec<u8>>,
    /// The credential id inside the authenticator data on registration.
    pub attested_id: Option<Vec<u8>>,
    /// The `id` and `rawId` of the answer.
    pub response_id: Option<Vec<u8>>,
    /// `rawId` only, so it differs from `id`.
    pub raw_id: Option<Vec<u8>>,
    pub kind: Option<String>,
    pub user_handle: Option<Option<Vec<u8>>>,
    pub fmt: Option<String>,
    pub bad_signature: bool,
}

#[derive(Debug)]
enum Key {
    Es256(EcdsaKeyPair),
    Ed25519(Ed25519KeyPair),
    Rs256(RsaKeyPair),
}

#[derive(Debug)]
struct Credential {
    id: Vec<u8>,
    user_handle: Vec<u8>,
    key: Key,
    count: u32,
}

/// Holds its passkeys like a platform authenticator; signs the newest one in unless
/// [`FakeAuthenticator::select`] picks another.
#[derive(Debug)]
pub struct FakeAuthenticator {
    rp_id: String,
    origin: String,
    flags: u8,
    counter_step: u32,
    credentials: Vec<Credential>,
    selected: Option<usize>,
}

impl FakeAuthenticator {
    /// Answers for `origin`, with UP and UV set and a counter that goes up by one.
    #[must_use]
    pub fn new(rp_id: &str, origin: &str) -> Self {
        Self {
            rp_id: rp_id.to_string(),
            origin: origin.to_string(),
            flags: UP | UV,
            counter_step: 1,
            credentials: Vec::new(),
            selected: None,
        }
    }

    /// Like an Apple or Google synced passkey: backed up, and the counter stays 0.
    #[must_use]
    pub fn synced(mut self) -> Self {
        self.flags |= BE | BS;
        self.counter_step = 0;
        self
    }

    pub fn select(&mut self, index: usize) {
        self.selected = Some(index);
    }

    #[must_use]
    pub fn credential_id(&self, index: usize) -> &[u8] {
        &self.credentials[index].id
    }

    /// # Panics
    /// When the options lack a challenge or `user.id`.
    pub fn create(&mut self, options: &Value, alg: Alg) -> Value {
        self.create_with(options, alg, &Tamper::default())
    }

    /// # Panics
    /// When the options lack a challenge or `user.id`.
    pub fn create_with(&mut self, options: &Value, alg: Alg, tamper: &Tamper) -> Value {
        let rng = SystemRandom::new();
        let mut id = vec![0_u8; 16];
        rng.fill(&mut id).expect("random");
        let key = match alg {
            Alg::Es256 => {
                let pkcs8 = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, &rng)
                    .expect("key");
                Key::Es256(
                    EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, pkcs8.as_ref(), &rng)
                        .expect("key"),
                )
            }
            Alg::EdDsa => {
                let pkcs8 = Ed25519KeyPair::generate_pkcs8(&rng).expect("key");
                Key::Ed25519(Ed25519KeyPair::from_pkcs8(pkcs8.as_ref()).expect("key"))
            }
            Alg::Rs256 => Key::Rs256(
                RsaKeyPair::from_der(&STANDARD.decode(RSA_KEY).expect("base64")).expect("key"),
            ),
        };
        let user_handle = decode(options["user"]["id"].as_str().expect("user.id"));
        let rp_id = options["rp"]["id"]
            .as_str()
            .unwrap_or(&self.rp_id)
            .to_string();
        let credential = Credential {
            id,
            user_handle,
            key,
            count: 0,
        };
        let count = tamper.sign_count.unwrap_or(credential.count);
        let mut auth_data =
            self.header(tamper.rp_id.as_deref().unwrap_or(&rp_id), AT, count, tamper);
        if !tamper.no_attested_data {
            auth_data.extend_from_slice(&[0; 16]);
            let attested_id = tamper.attested_id.as_ref().unwrap_or(&credential.id);
            auth_data.extend_from_slice(
                &u16::try_from(attested_id.len())
                    .expect("short id")
                    .to_be_bytes(),
            );
            auth_data.extend_from_slice(attested_id);
            auth_data.extend(
                tamper
                    .cose_key
                    .clone()
                    .unwrap_or_else(|| cose_key(&credential.key)),
            );
        }
        auth_data.extend_from_slice(&tamper.trailing);

        let mut object = Vec::new();
        cbor::map_header(&mut object, 3);
        cbor::text(&mut object, "fmt");
        cbor::text(&mut object, tamper.fmt.as_deref().unwrap_or("none"));
        cbor::text(&mut object, "attStmt");
        cbor::map_header(&mut object, 0);
        cbor::text(&mut object, "authData");
        cbor::bytes(&mut object, &auth_data);
        object.extend_from_slice(&tamper.attestation_trailing);

        let client_data = self.client_data("webauthn.create", options, tamper);
        let response_id = tamper
            .response_id
            .clone()
            .unwrap_or_else(|| credential.id.clone());
        self.credentials.push(credential);
        self.selected = None;
        json!({
            "id": encode(&response_id),
            "rawId": encode(tamper.raw_id.as_ref().unwrap_or(&response_id)),
            "type": tamper.kind.as_deref().unwrap_or("public-key"),
            "authenticatorAttachment": "platform",
            "clientExtensionResults": {},
            "response": {
                "clientDataJSON": encode(&client_data),
                "attestationObject": encode(&object),
                "transports": ["internal", "hybrid", "internal", "telepathy"],
            },
        })
    }

    /// # Panics
    /// When there is no passkey yet, or the options lack a challenge.
    pub fn get(&mut self, options: &Value) -> Value {
        self.get_with(options, &Tamper::default())
    }

    /// # Panics
    /// When there is no passkey yet, or the options lack a challenge.
    pub fn get_with(&mut self, options: &Value, tamper: &Tamper) -> Value {
        let index = self.selected.unwrap_or(self.credentials.len() - 1);
        let step = self.counter_step;
        self.credentials[index].count += step;
        let credential = &self.credentials[index];
        let rp_id = options["rpId"].as_str().unwrap_or(&self.rp_id).to_string();
        let count = tamper.sign_count.unwrap_or(credential.count);
        let extra = if tamper.attested_on_get { AT } else { 0 };
        let mut auth_data = self.header(
            tamper.rp_id.as_deref().unwrap_or(&rp_id),
            extra,
            count,
            tamper,
        );
        if tamper.attested_on_get {
            auth_data.extend_from_slice(&[0; 16]);
            auth_data.extend_from_slice(
                &u16::try_from(credential.id.len())
                    .expect("short id")
                    .to_be_bytes(),
            );
            auth_data.extend_from_slice(&credential.id);
            auth_data.extend(cose_key(&credential.key));
        }
        auth_data.extend_from_slice(&tamper.trailing);
        let client_data = self.client_data("webauthn.get", options, tamper);
        let mut signed = auth_data.clone();
        signed.extend_from_slice(digest(&SHA256, &client_data).as_ref());
        let mut signature = sign(&credential.key, &signed);
        if tamper.bad_signature {
            let last = signature.len() - 1;
            signature[last] ^= 1;
        }
        let response_id = tamper
            .response_id
            .clone()
            .unwrap_or_else(|| credential.id.clone());
        let user_handle = match &tamper.user_handle {
            Some(handle) => handle.as_ref().map(|h| encode(h)),
            None => Some(encode(&credential.user_handle)),
        };
        json!({
            "id": encode(&response_id),
            "rawId": encode(tamper.raw_id.as_ref().unwrap_or(&response_id)),
            "type": tamper.kind.as_deref().unwrap_or("public-key"),
            "authenticatorAttachment": "platform",
            "clientExtensionResults": {},
            "response": {
                "clientDataJSON": encode(tamper.unsigned_client_data.as_ref().unwrap_or(&client_data)),
                "authenticatorData": encode(&auth_data),
                "signature": encode(&signature),
                "userHandle": user_handle,
            },
        })
    }

    fn header(&self, rp_id: &str, extra: u8, count: u32, tamper: &Tamper) -> Vec<u8> {
        let mut bytes = digest(&SHA256, rp_id.as_bytes()).as_ref().to_vec();
        bytes.push(((self.flags | extra) & !tamper.clear_flags) | tamper.set_flags);
        bytes.extend_from_slice(&count.to_be_bytes());
        bytes
    }

    fn client_data(&self, kind: &str, options: &Value, tamper: &Tamper) -> Vec<u8> {
        if let Some(raw) = &tamper.client_data {
            return raw.clone();
        }
        let mut data = json!({
            "type": tamper.client_data_type.as_deref().unwrap_or(kind),
            "challenge": tamper.challenge.as_deref()
                .unwrap_or_else(|| options["challenge"].as_str().expect("challenge")),
            "origin": tamper.origin.as_deref().unwrap_or(&self.origin),
            "crossOrigin": tamper.cross_origin.unwrap_or(false),
        });
        if let Some(top) = &tamper.top_origin {
            data["topOrigin"] = json!(top);
        }
        serde_json::to_vec(&data).expect("json")
    }
}

#[must_use]
pub fn encode(bytes: &[u8]) -> String {
    URL_SAFE_NO_PAD.encode(bytes)
}

fn decode(text: &str) -> Vec<u8> {
    URL_SAFE_NO_PAD.decode(text).expect("base64url")
}

fn sign(key: &Key, message: &[u8]) -> Vec<u8> {
    let rng = SystemRandom::new();
    match key {
        Key::Es256(pair) => pair.sign(&rng, message).expect("sign").as_ref().to_vec(),
        Key::Ed25519(pair) => pair.sign(message).as_ref().to_vec(),
        Key::Rs256(pair) => {
            let mut signature = vec![0; pair.public().modulus_len()];
            pair.sign(&RSA_PKCS1_SHA256, &rng, message, &mut signature)
                .expect("sign");
            signature
        }
    }
}

/// The COSE key the authenticator puts in its attested credential data.
fn cose_key(key: &Key) -> Vec<u8> {
    let mut out = Vec::new();
    match key {
        Key::Es256(pair) => {
            let point = pair.public_key().as_ref();
            cbor::map_header(&mut out, 5);
            cbor::int(&mut out, 1);
            cbor::int(&mut out, 2);
            cbor::int(&mut out, 3);
            cbor::int(&mut out, -7);
            cbor::int(&mut out, -1);
            cbor::int(&mut out, 1);
            cbor::int(&mut out, -2);
            cbor::bytes(&mut out, &point[1..33]);
            cbor::int(&mut out, -3);
            cbor::bytes(&mut out, &point[33..65]);
        }
        Key::Ed25519(pair) => {
            cbor::map_header(&mut out, 4);
            cbor::int(&mut out, 1);
            cbor::int(&mut out, 1);
            cbor::int(&mut out, 3);
            cbor::int(&mut out, -8);
            cbor::int(&mut out, -1);
            cbor::int(&mut out, 6);
            cbor::int(&mut out, -2);
            cbor::bytes(&mut out, pair.public_key().as_ref());
        }
        Key::Rs256(pair) => {
            let parts = PublicKeyComponents::<Vec<u8>>::from(pair.public());
            cbor::map_header(&mut out, 4);
            cbor::int(&mut out, 1);
            cbor::int(&mut out, 3);
            cbor::int(&mut out, 3);
            cbor::int(&mut out, -257);
            cbor::int(&mut out, -1);
            cbor::bytes(&mut out, &parts.n);
            cbor::int(&mut out, -2);
            cbor::bytes(&mut out, &parts.e);
        }
    }
    out
}

/// Just enough CBOR (RFC 8949) to write COSE keys and attestation objects by hand, so
/// the verifier's decoder is tested against an encoder it does not share.
pub mod cbor {
    fn head(out: &mut Vec<u8>, major: u8, value: u64) {
        let major = major << 5;
        match value {
            0..=23 => out.push(major | u8::try_from(value).expect("small")),
            24..=0xff => {
                out.push(major | 24);
                out.push(u8::try_from(value).expect("u8"));
            }
            0x100..=0xffff => {
                out.push(major | 25);
                out.extend_from_slice(&u16::try_from(value).expect("u16").to_be_bytes());
            }
            0x1_0000..=0xffff_ffff => {
                out.push(major | 26);
                out.extend_from_slice(&u32::try_from(value).expect("u32").to_be_bytes());
            }
            _ => {
                out.push(major | 27);
                out.extend_from_slice(&value.to_be_bytes());
            }
        }
    }

    pub fn int(out: &mut Vec<u8>, value: i64) {
        if value >= 0 {
            head(out, 0, value.unsigned_abs());
        } else {
            head(out, 1, (-1 - value).unsigned_abs());
        }
    }

    pub fn bytes(out: &mut Vec<u8>, value: &[u8]) {
        head(out, 2, value.len() as u64);
        out.extend_from_slice(value);
    }

    pub fn text(out: &mut Vec<u8>, value: &str) {
        head(out, 3, value.len() as u64);
        out.extend_from_slice(value.as_bytes());
    }

    pub fn map_header(out: &mut Vec<u8>, entries: u64) {
        head(out, 5, entries);
    }
}
