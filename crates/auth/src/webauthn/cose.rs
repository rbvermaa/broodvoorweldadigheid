//! The credential public keys we accept, as COSE keys (RFC 9052/9053, RFC 8230), and the
//! signature check for each.

use ciborium::Value;
use ring::signature::{
    ECDSA_P256_SHA256_ASN1, ED25519, RSA_PKCS1_2048_8192_SHA256, RsaPublicKeyComponents,
    UnparsedPublicKey,
};

use super::Error;
use super::cbor::{int_key, map_entries};

pub const ES256: i64 = -7;
pub const EDDSA: i64 = -8;
pub const RS256: i64 = -257;
/// The algorithms offered in `pubKeyCredParams`, in order of preference.
pub const ALGORITHMS: [i64; 3] = [EDDSA, ES256, RS256];

const KTY: i64 = 1;
const ALG: i64 = 3;
const KTY_OKP: i64 = 1;
const KTY_EC2: i64 = 2;
const KTY_RSA: i64 = 3;
const CRV_P256: i64 = 1;
const CRV_ED25519: i64 = 6;
/// The bounds ring's `RSA_PKCS1_2048_8192_SHA256` accepts, in bytes.
const RSA_MIN: usize = 256;
const RSA_MAX: usize = 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PublicKey {
    /// The uncompressed P-256 point: `04 || x || y`.
    Es256(Vec<u8>),
    Ed25519(Vec<u8>),
    Rs256 {
        n: Vec<u8>,
        e: Vec<u8>,
    },
}

impl PublicKey {
    #[must_use]
    pub fn alg(&self) -> i64 {
        match self {
            Self::Es256(_) => ES256,
            Self::Ed25519(_) => EDDSA,
            Self::Rs256 { .. } => RS256,
        }
    }

    /// Decodes a COSE key. The parameters must fit the algorithm exactly; anything else
    /// is refused.
    ///
    /// # Errors
    /// `UnsupportedKey` for another algorithm, key type, curve or size.
    pub fn from_cose(value: &Value) -> Result<Self, Error> {
        let entries = map_entries(value)?;
        let mut params = std::collections::BTreeMap::new();
        for (key, value) in entries {
            let label =
                int_key(key).ok_or(Error::UnsupportedKey("a label that is not an integer"))?;
            if params.insert(label, value).is_some() {
                return Err(Error::UnsupportedKey("a label twice"));
            }
        }
        let int = |label: i64| params.get(&label).and_then(|v| int_key(v));
        let bytes = |label: i64| match params.get(&label) {
            Some(Value::Bytes(bytes)) => Some(bytes.clone()),
            _ => None,
        };
        let alg = int(ALG).ok_or(Error::UnsupportedKey("no alg"))?;
        let kty = int(KTY).ok_or(Error::UnsupportedKey("no kty"))?;
        match (alg, kty) {
            (ES256, KTY_EC2) => {
                if int(-1) != Some(CRV_P256) {
                    return Err(Error::UnsupportedKey("ES256 needs curve P-256"));
                }
                let (Some(x), Some(y)) = (bytes(-2), bytes(-3)) else {
                    return Err(Error::UnsupportedKey("ES256 needs x and y"));
                };
                if x.len() != 32 || y.len() != 32 {
                    return Err(Error::UnsupportedKey("ES256 coordinates are 32 bytes"));
                }
                let mut point = Vec::with_capacity(65);
                point.push(4);
                point.extend_from_slice(&x);
                point.extend_from_slice(&y);
                Ok(Self::Es256(point))
            }
            (EDDSA, KTY_OKP) => {
                if int(-1) != Some(CRV_ED25519) {
                    return Err(Error::UnsupportedKey("EdDSA needs curve Ed25519"));
                }
                match bytes(-2) {
                    Some(x) if x.len() == 32 => Ok(Self::Ed25519(x)),
                    _ => Err(Error::UnsupportedKey("Ed25519 keys are 32 bytes")),
                }
            }
            (RS256, KTY_RSA) => {
                let (Some(n), Some(e)) = (bytes(-1), bytes(-2)) else {
                    return Err(Error::UnsupportedKey("RS256 needs n and e"));
                };
                let n_ok = (RSA_MIN..=RSA_MAX).contains(&n.len())
                    && n.first().is_some_and(|top| *top >= 0x80);
                let e_value = e.iter().fold(0_u64, |acc, b| (acc << 8) | u64::from(*b));
                let e_ok = (1..=4).contains(&e.len())
                    && e.first() != Some(&0)
                    && e_value >= 3
                    && e_value % 2 == 1;
                if !n_ok || !e_ok {
                    return Err(Error::UnsupportedKey("RS256 key size"));
                }
                Ok(Self::Rs256 { n, e })
            }
            (ES256 | EDDSA | RS256, _) => Err(Error::UnsupportedKey("key type does not fit alg")),
            _ => Err(Error::UnsupportedKey("algorithm")),
        }
    }

    /// Decodes stored COSE key bytes, which must hold one key and nothing after it.
    ///
    /// # Errors
    /// `Cbor`, `TrailingBytes` or `UnsupportedKey`.
    pub fn from_cose_bytes(bytes: &[u8]) -> Result<Self, Error> {
        let mut rest = bytes;
        let value = super::cbor::decode(&mut rest)?;
        if !rest.is_empty() {
            return Err(Error::TrailingBytes);
        }
        Self::from_cose(&value)
    }

    #[must_use]
    pub fn verify(&self, message: &[u8], signature: &[u8]) -> bool {
        match self {
            Self::Es256(point) => UnparsedPublicKey::new(&ECDSA_P256_SHA256_ASN1, point)
                .verify(message, signature)
                .is_ok(),
            Self::Ed25519(key) => UnparsedPublicKey::new(&ED25519, key)
                .verify(message, signature)
                .is_ok(),
            Self::Rs256 { n, e } => RsaPublicKeyComponents { n, e }
                .verify(&RSA_PKCS1_2048_8192_SHA256, message, signature)
                .is_ok(),
        }
    }
}
