//! Staff passkeys: our own WebAuthn relying party (F13, ADR 0063), following W3C WebAuthn
//! Level 3 §7.1 (registering a new credential) and §7.2 (verifying an authentication
//! assertion). Only `none` attestation; ES256, EdDSA (Ed25519) and RS256 keys.
//!
//! The server keeps a [`Pending`] challenge in the session, gives the browser the options
//! JSON, and hands the browser's `toJSON()` answer back here.

mod authdata;
mod cbor;
pub mod cose;
mod origin;

use base64::Engine;
use base64::alphabet::URL_SAFE;
use base64::engine::{DecodePaddingMode, GeneralPurpose, GeneralPurposeConfig};
use jiff::{SignedDuration, Timestamp};
use ring::digest::{SHA256, digest};
use ring::rand::{SecureRandom, SystemRandom};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use authdata::AuthenticatorData;
pub use cose::PublicKey;
pub use origin::RelyingParty;

/// How long a challenge may be answered; also the `timeout` the browser gets.
pub const CHALLENGE_VALID: SignedDuration = SignedDuration::from_mins(5);
const CHALLENGE_BYTES: usize = 32;
const USER_HANDLE_BYTES: usize = 32;
/// §7.1 step 23.
pub const MAX_CREDENTIAL_ID: usize = 1023;
const TRANSPORTS: [&str; 6] = ["usb", "nfc", "ble", "smart-card", "hybrid", "internal"];

/// base64url as browsers write it: no padding, but padding is not an error.
const B64: GeneralPurpose = GeneralPurpose::new(
    &URL_SAFE,
    GeneralPurposeConfig::new()
        .with_encode_padding(false)
        .with_decode_padding_mode(DecodePaddingMode::Indifferent),
);

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum Error {
    #[error("no random bytes")]
    Random,
    #[error("the browser's answer is not the expected JSON")]
    Json,
    #[error("a field is not base64url")]
    Base64,
    #[error("the credential type is not public-key")]
    CredentialType,
    #[error("id and rawId differ")]
    IdMismatch,
    #[error("the challenge was made for the other ceremony")]
    WrongCeremony,
    #[error("the challenge expired")]
    ChallengeExpired,
    #[error("clientDataJSON is not UTF-8 JSON")]
    ClientData,
    #[error("clientDataJSON has the wrong type")]
    ClientDataType,
    #[error("clientDataJSON has another challenge")]
    ChallengeMismatch,
    #[error("clientDataJSON has another origin")]
    OriginMismatch,
    #[error("the ceremony ran in a cross-origin frame")]
    CrossOrigin,
    #[error("malformed CBOR")]
    Cbor,
    #[error("authenticator data is too short")]
    Truncated,
    #[error("bytes after the authenticator data")]
    TrailingBytes,
    #[error("rpIdHash is not the hash of our RP ID")]
    RpIdHash,
    #[error("the user was not present")]
    UserNotPresent,
    #[error("the user was not verified")]
    UserNotVerified,
    #[error("backup state set without backup eligibility")]
    BackupStateWithoutEligibility,
    #[error("backup eligibility changed since registration")]
    BackupEligibilityChanged,
    #[error("no attested credential data on registration")]
    AttestedDataMissing,
    #[error("attested credential data on sign-in")]
    AttestedDataOnSignIn,
    #[error("authenticator extensions are not handled")]
    Extensions,
    #[error("the credential id is empty or longer than 1023 bytes")]
    CredentialIdLength,
    #[error("the credential id differs from the one in the authenticator data")]
    CredentialIdMismatch,
    #[error("unsupported public key: {0}")]
    UnsupportedKey(&'static str),
    #[error("no user handle")]
    UserHandleMissing,
    #[error("the credential belongs to another user handle")]
    UserHandleMismatch,
    #[error("the assertion is for another credential")]
    WrongCredential,
    #[error("the signature does not verify")]
    BadSignature,
    #[error("the signature counter did not go up")]
    SignCount,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Ceremony {
    Register,
    SignIn,
}

/// A challenge waiting for its answer, kept in the session. Taking it out of the session
/// and passing it here by value makes it single use within one session; two requests that
/// load the same session at once can both see it (ADR 0063).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Pending {
    ceremony: Ceremony,
    /// base64url of 32 random bytes.
    challenge: String,
    expires_at: Timestamp,
    /// The `user.id` a registration was offered for.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    user_handle: Option<Vec<u8>>,
}

impl Pending {
    fn new(ceremony: Ceremony, now: Timestamp) -> Result<Self, Error> {
        Ok(Self {
            ceremony,
            challenge: B64.encode(random::<CHALLENGE_BYTES>()?),
            expires_at: now
                .checked_add(CHALLENGE_VALID)
                .map_err(|_| Error::Random)?,
            user_handle: None,
        })
    }

    #[must_use]
    pub fn ceremony(&self) -> Ceremony {
        self.ceremony
    }

    #[must_use]
    pub fn expires_at(&self) -> Timestamp {
        self.expires_at
    }

    fn check(&self, ceremony: Ceremony, now: Timestamp) -> Result<(), Error> {
        if self.ceremony != ceremony {
            return Err(Error::WrongCeremony);
        }
        if now >= self.expires_at {
            return Err(Error::ChallengeExpired);
        }
        Ok(())
    }
}

fn random<const N: usize>() -> Result<[u8; N], Error> {
    let mut bytes = [0_u8; N];
    SystemRandom::new()
        .fill(&mut bytes)
        .map_err(|_| Error::Random)?;
    Ok(bytes)
}

/// A new opaque `user.id` for a staff member: random, so it says nothing about their
/// database id or address.
///
/// # Errors
/// `Random` when the system has no random bytes.
pub fn new_user_handle() -> Result<Vec<u8>, Error> {
    Ok(random::<USER_HANDLE_BYTES>()?.to_vec())
}

/// Who registers a passkey, as the browser shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct User<'a> {
    pub handle: &'a [u8],
    pub name: &'a str,
    pub display_name: &'a str,
}

/// A passkey we know, as stored.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredPasskey {
    pub credential_id: Vec<u8>,
    /// The COSE key bytes from registration.
    pub public_key: Vec<u8>,
    pub sign_count: u32,
    pub backup_eligible: bool,
    /// The `user.id` of the staff member the passkey belongs to.
    pub user_handle: Vec<u8>,
}

/// A verified new passkey, to store.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewPasskey {
    pub credential_id: Vec<u8>,
    pub public_key: Vec<u8>,
    pub alg: i64,
    pub sign_count: u32,
    pub backup_eligible: bool,
    pub backup_state: bool,
    pub transports: Vec<String>,
    /// The `user.id` the options carried; the caller stores the passkey only for the staff
    /// member who has it.
    pub user_handle: Vec<u8>,
}

/// What a verified sign-in changes on the stored passkey.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SignedIn {
    pub sign_count: u32,
    pub backup_state: bool,
}

/// `PublicKeyCredentialCreationOptionsJSON` for `parseCreationOptionsFromJSON`, and the
/// challenge to keep. `exclude` lists the user's own passkeys, so an authenticator is not
/// registered twice.
///
/// # Errors
/// `Random` when the system has no random bytes.
pub fn start_registration(
    rp: &RelyingParty,
    user: &User<'_>,
    exclude: &[Vec<u8>],
    now: Timestamp,
) -> Result<(Value, Pending), Error> {
    let mut pending = Pending::new(Ceremony::Register, now)?;
    pending.user_handle = Some(user.handle.to_vec());
    let params: Vec<Value> = cose::ALGORITHMS
        .iter()
        .map(|alg| json!({ "type": "public-key", "alg": alg }))
        .collect();
    let exclude: Vec<Value> = exclude
        .iter()
        .map(|id| json!({ "type": "public-key", "id": B64.encode(id) }))
        .collect();
    let options = json!({
        "rp": { "id": rp.id(), "name": rp.name() },
        "user": {
            "id": B64.encode(user.handle),
            "name": user.name,
            "displayName": user.display_name,
        },
        "challenge": pending.challenge,
        "pubKeyCredParams": params,
        "timeout": CHALLENGE_VALID.as_secs() * 1000,
        "excludeCredentials": exclude,
        "authenticatorSelection": {
            "residentKey": "required",
            "requireResidentKey": true,
            "userVerification": "required",
        },
        "attestation": "none",
    });
    Ok((options, pending))
}

/// `PublicKeyCredentialRequestOptionsJSON` for `parseRequestOptionsFromJSON`: no
/// `allowCredentials`, so the browser offers the discoverable passkeys for our RP ID.
///
/// # Errors
/// `Random` when the system has no random bytes.
pub fn start_sign_in(rp: &RelyingParty, now: Timestamp) -> Result<(Value, Pending), Error> {
    let pending = Pending::new(Ceremony::SignIn, now)?;
    let options = json!({
        "challenge": pending.challenge,
        "timeout": CHALLENGE_VALID.as_secs() * 1000,
        "rpId": rp.id(),
        "allowCredentials": [],
        "userVerification": "required",
    });
    Ok((options, pending))
}

fn b64(field: &str) -> Result<Vec<u8>, Error> {
    B64.decode(field).map_err(|_| Error::Base64)
}

/// The fields of `PublicKeyCredential.toJSON()` that both ceremonies share.
fn credential_id(id: &str, raw_id: &str, kind: &str) -> Result<Vec<u8>, Error> {
    if kind != "public-key" {
        return Err(Error::CredentialType);
    }
    let raw = b64(raw_id)?;
    if b64(id)? != raw {
        return Err(Error::IdMismatch);
    }
    Ok(raw)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RegistrationJson {
    id: String,
    raw_id: String,
    #[serde(rename = "type")]
    kind: String,
    response: AttestationJson,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct AttestationJson {
    #[serde(rename = "clientDataJSON")]
    client_data_json: String,
    attestation_object: String,
    #[serde(default)]
    transports: Vec<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct AuthenticationJson {
    id: String,
    raw_id: String,
    #[serde(rename = "type")]
    kind: String,
    response: AssertionJson,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct AssertionJson {
    #[serde(rename = "clientDataJSON")]
    client_data_json: String,
    authenticator_data: String,
    signature: String,
    user_handle: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ClientData {
    #[serde(rename = "type")]
    kind: String,
    challenge: String,
    origin: String,
    cross_origin: Option<bool>,
    top_origin: Option<String>,
}

/// §7.1 steps 5–10 and §7.2 steps 9–15.
fn check_client_data(
    rp: &RelyingParty,
    pending: &Pending,
    json: &[u8],
    kind: &str,
) -> Result<(), Error> {
    let text = std::str::from_utf8(json).map_err(|_| Error::ClientData)?;
    let data: ClientData = serde_json::from_str(text).map_err(|_| Error::ClientData)?;
    if data.kind != kind {
        return Err(Error::ClientDataType);
    }
    if data.challenge != pending.challenge {
        return Err(Error::ChallengeMismatch);
    }
    if data.origin != rp.origin() {
        return Err(Error::OriginMismatch);
    }
    if data.cross_origin.unwrap_or(false) || data.top_origin.is_some() {
        return Err(Error::CrossOrigin);
    }
    Ok(())
}

/// §7.1 steps 13–17 and §7.2 steps 16–19: flags we demand of every ceremony.
fn check_flags(rp: &RelyingParty, data: &AuthenticatorData<'_>) -> Result<(), Error> {
    if data.rp_id_hash != digest(&SHA256, rp.id().as_bytes()).as_ref() {
        return Err(Error::RpIdHash);
    }
    if !data.user_present() {
        return Err(Error::UserNotPresent);
    }
    if !data.user_verified() {
        return Err(Error::UserNotVerified);
    }
    if data.backup_state() && !data.backup_eligible() {
        return Err(Error::BackupStateWithoutEligibility);
    }
    Ok(())
}

/// Verifies a registration (§7.1) answered with `PublicKeyCredential.toJSON()`. The caller
/// still checks that no staff member has the credential id yet (step 24).
///
/// # Errors
/// The first step that fails.
pub fn finish_registration(
    rp: &RelyingParty,
    pending: Pending,
    response_json: &str,
    now: Timestamp,
) -> Result<NewPasskey, Error> {
    pending.check(Ceremony::Register, now)?;
    let user_handle = pending.user_handle.clone().ok_or(Error::WrongCeremony)?;
    let response: RegistrationJson =
        serde_json::from_str(response_json).map_err(|_| Error::Json)?;
    let id = credential_id(&response.id, &response.raw_id, &response.kind)?;
    let client_data = b64(&response.response.client_data_json)?;
    check_client_data(rp, &pending, &client_data, "webauthn.create")?;

    // Step 12: fmt, authData and attStmt. We ask for `none` and treat every format as
    // `none`: neither fmt nor attStmt is checked.
    let object = b64(&response.response.attestation_object)?;
    let mut rest = object.as_slice();
    let value = cbor::decode(&mut rest)?;
    if !rest.is_empty() {
        return Err(Error::TrailingBytes);
    }
    let [fmt, auth_data, att_stmt] = cbor::text_fields(&value, ["fmt", "authData", "attStmt"])?;
    let (
        Some(ciborium::Value::Text(_)),
        Some(ciborium::Value::Bytes(auth_data)),
        Some(ciborium::Value::Map(_)),
    ) = (fmt, auth_data, att_stmt)
    else {
        return Err(Error::Cbor);
    };

    let data = AuthenticatorData::parse(auth_data)?;
    check_flags(rp, &data)?;
    if let Some(extensions) = &data.extensions {
        check_registration_extensions(extensions)?;
    }
    let attested = data.attested.as_ref().ok_or(Error::AttestedDataMissing)?;
    if attested.credential_id.is_empty() || attested.credential_id.len() > MAX_CREDENTIAL_ID {
        return Err(Error::CredentialIdLength);
    }
    if attested.credential_id != id.as_slice() {
        return Err(Error::CredentialIdMismatch);
    }
    let key = PublicKey::from_cose_bytes(attested.public_key)?;

    let mut transports: Vec<String> = Vec::new();
    for transport in response.response.transports {
        if TRANSPORTS.contains(&transport.as_str()) && !transports.contains(&transport) {
            transports.push(transport);
        }
    }
    Ok(NewPasskey {
        credential_id: id,
        public_key: attested.public_key.to_vec(),
        alg: key.alg(),
        sign_count: data.sign_count,
        backup_eligible: data.backup_eligible(),
        backup_state: data.backup_state(),
        transports,
        user_handle,
    })
}

/// §7.1 step 20. We ask for no extensions, but Chromium asks security keys for
/// `credProtect` on discoverable credentials, and the key reports it. That output is
/// harmless; anything else is refused.
fn check_registration_extensions(extensions: &ciborium::Value) -> Result<(), Error> {
    let [cred_protect] = cbor::text_fields(extensions, ["credProtect"])?;
    let known = usize::from(cred_protect.is_some());
    if cbor::map_entries(extensions)?.len() != known {
        return Err(Error::Extensions);
    }
    match cred_protect.map(cbor::int_key) {
        None | Some(Some(1..=3)) => Ok(()),
        Some(_) => Err(Error::Extensions),
    }
}

/// A sign-in answer, parsed so the caller can look up the passkey it names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Assertion {
    credential_id: Vec<u8>,
    user_handle: Option<Vec<u8>>,
    client_data: Vec<u8>,
    authenticator_data: Vec<u8>,
    signature: Vec<u8>,
}

impl Assertion {
    /// Parses `PublicKeyCredential.toJSON()` from `navigator.credentials.get`.
    ///
    /// # Errors
    /// `Json`, `Base64`, `CredentialType` or `IdMismatch`.
    pub fn from_json(response_json: &str) -> Result<Self, Error> {
        let response: AuthenticationJson =
            serde_json::from_str(response_json).map_err(|_| Error::Json)?;
        let credential_id = credential_id(&response.id, &response.raw_id, &response.kind)?;
        let user_handle = match response.response.user_handle.as_deref() {
            None | Some("") => None,
            Some(handle) => Some(b64(handle)?),
        };
        Ok(Self {
            credential_id,
            user_handle,
            client_data: b64(&response.response.client_data_json)?,
            authenticator_data: b64(&response.response.authenticator_data)?,
            signature: b64(&response.response.signature)?,
        })
    }

    #[must_use]
    pub fn credential_id(&self) -> &[u8] {
        &self.credential_id
    }

    #[must_use]
    pub fn user_handle(&self) -> Option<&[u8]> {
        self.user_handle.as_deref()
    }
}

/// Verifies a sign-in (§7.2) against the passkey the assertion names. On success the
/// caller stores the new sign count and backup state, and signs the staff member in.
///
/// # Errors
/// The first step that fails.
pub fn finish_sign_in(
    rp: &RelyingParty,
    pending: Pending,
    assertion: &Assertion,
    stored: &StoredPasskey,
    now: Timestamp,
) -> Result<SignedIn, Error> {
    pending.check(Ceremony::SignIn, now)?;
    if assertion.credential_id != stored.credential_id {
        return Err(Error::WrongCredential);
    }
    // Step 6: with no allowCredentials the authenticator must name the user, and the
    // passkey must be theirs.
    let handle = assertion
        .user_handle
        .as_deref()
        .ok_or(Error::UserHandleMissing)?;
    if handle != stored.user_handle.as_slice() {
        return Err(Error::UserHandleMismatch);
    }
    check_client_data(rp, &pending, &assertion.client_data, "webauthn.get")?;
    let data = AuthenticatorData::parse(&assertion.authenticator_data)?;
    if data.attested.is_some() {
        return Err(Error::AttestedDataOnSignIn);
    }
    if data.extensions.is_some() {
        return Err(Error::Extensions);
    }
    check_flags(rp, &data)?;
    if data.backup_eligible() != stored.backup_eligible {
        return Err(Error::BackupEligibilityChanged);
    }

    let key = PublicKey::from_cose_bytes(&stored.public_key)?;
    let mut signed = assertion.authenticator_data.clone();
    signed.extend_from_slice(digest(&SHA256, &assertion.client_data).as_ref());
    if !key.verify(&signed, &assertion.signature) {
        return Err(Error::BadSignature);
    }

    // Step 22: a counter that does not go up may mean a cloned authenticator. Synced
    // passkeys always report 0, so 0 after 0 is fine.
    let both_zero = data.sign_count == 0 && stored.sign_count == 0;
    if !both_zero && data.sign_count <= stored.sign_count {
        return Err(Error::SignCount);
    }
    Ok(SignedIn {
        sign_count: data.sign_count,
        backup_state: data.backup_state(),
    })
}
