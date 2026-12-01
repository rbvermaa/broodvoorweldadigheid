//! Authenticator data (WebAuthn L3 §6.1).

use super::Error;
use super::cbor;

const UP: u8 = 0x01;
const UV: u8 = 0x04;
const BE: u8 = 0x08;
const BS: u8 = 0x10;
const AT: u8 = 0x40;
const ED: u8 = 0x80;
const HEADER: usize = 37;
const AAGUID: usize = 16;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Attested<'a> {
    pub credential_id: &'a [u8],
    /// The COSE key exactly as the authenticator encoded it.
    pub public_key: &'a [u8],
}

#[derive(Debug, Clone, PartialEq)]
pub struct AuthenticatorData<'a> {
    pub rp_id_hash: &'a [u8],
    flags: u8,
    pub sign_count: u32,
    pub attested: Option<Attested<'a>>,
    /// The extension outputs map, when ED is set.
    pub extensions: Option<ciborium::Value>,
}

impl<'a> AuthenticatorData<'a> {
    /// Splits the bytes into their parts. Nothing may follow the last part.
    pub fn parse(bytes: &'a [u8]) -> Result<Self, Error> {
        if bytes.len() < HEADER {
            return Err(Error::Truncated);
        }
        let (header, mut rest) = bytes.split_at(HEADER);
        let flags = header[32];
        let sign_count = u32::from_be_bytes([header[33], header[34], header[35], header[36]]);
        let attested = if flags & AT == 0 {
            None
        } else {
            if rest.len() < AAGUID + 2 {
                return Err(Error::Truncated);
            }
            let len = usize::from(u16::from_be_bytes([rest[AAGUID], rest[AAGUID + 1]]));
            rest = &rest[AAGUID + 2..];
            if rest.len() < len {
                return Err(Error::Truncated);
            }
            let (credential_id, after_id) = rest.split_at(len);
            let mut after_key = after_id;
            cbor::decode(&mut after_key)?;
            let public_key = &after_id[..after_id.len() - after_key.len()];
            rest = after_key;
            Some(Attested {
                credential_id,
                public_key,
            })
        };
        let extensions = if flags & ED == 0 {
            None
        } else {
            let value = cbor::decode(&mut rest)?;
            cbor::map_entries(&value)?;
            Some(value)
        };
        if !rest.is_empty() {
            return Err(Error::TrailingBytes);
        }
        Ok(Self {
            rp_id_hash: &header[..32],
            flags,
            sign_count,
            attested,
            extensions,
        })
    }

    pub fn user_present(&self) -> bool {
        self.flags & UP != 0
    }

    pub fn user_verified(&self) -> bool {
        self.flags & UV != 0
    }

    pub fn backup_eligible(&self) -> bool {
        self.flags & BE != 0
    }

    pub fn backup_state(&self) -> bool {
        self.flags & BS != 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn header(flags: u8, count: u32) -> Vec<u8> {
        let mut bytes = vec![7_u8; 32];
        bytes.push(flags);
        bytes.extend_from_slice(&count.to_be_bytes());
        bytes
    }

    fn attested(flags: u8, id: &[u8], key: &[u8]) -> Vec<u8> {
        let mut bytes = header(flags | AT, 1);
        bytes.extend_from_slice(&[0; AAGUID]);
        bytes.extend_from_slice(&u16::try_from(id.len()).expect("short").to_be_bytes());
        bytes.extend_from_slice(id);
        bytes.extend_from_slice(key);
        bytes
    }

    #[test]
    fn reads_flags_and_counter() {
        let bytes = header(UP | UV | BE | BS, 0x0102_0304);
        let data = AuthenticatorData::parse(&bytes).expect("parse");
        assert_eq!(data.rp_id_hash, &[7; 32]);
        assert!(data.user_present() && data.user_verified());
        assert!(data.backup_eligible() && data.backup_state());
        assert_eq!(data.sign_count, 0x0102_0304);
        assert_eq!(data.attested, None);
        let bare = header(0, 0);
        let data = AuthenticatorData::parse(&bare).expect("parse");
        assert!(!data.user_present() && !data.user_verified());
        assert!(!data.backup_eligible() && !data.backup_state());
    }

    #[test]
    fn short_data_is_truncated() {
        assert_eq!(AuthenticatorData::parse(&[0; 36]), Err(Error::Truncated));
        let mut short = header(AT, 0);
        short.extend_from_slice(&[0; AAGUID + 1]);
        assert_eq!(AuthenticatorData::parse(&short), Err(Error::Truncated));
        let mut long_id = header(AT, 0);
        long_id.extend_from_slice(&[0; AAGUID]);
        long_id.extend_from_slice(&[0, 9, 1, 2]);
        assert_eq!(AuthenticatorData::parse(&long_id), Err(Error::Truncated));
    }

    #[test]
    fn splits_credential_id_and_key() {
        let key = [0xa1, 0x01, 0x02];
        let bytes = attested(UP, b"cred", &key);
        let data = AuthenticatorData::parse(&bytes).expect("parse");
        let attested = data.attested.expect("attested");
        assert_eq!(attested.credential_id, b"cred");
        assert_eq!(attested.public_key, &key);
    }

    #[test]
    fn a_missing_key_is_malformed() {
        let bytes = attested(UP, b"cred", &[]);
        assert_eq!(AuthenticatorData::parse(&bytes), Err(Error::Cbor));
    }

    #[test]
    fn trailing_bytes_are_refused() {
        let mut plain = header(UP, 0);
        plain.push(0);
        assert_eq!(AuthenticatorData::parse(&plain), Err(Error::TrailingBytes));
        let bytes = attested(UP, b"cred", &[0xa1, 0x01, 0x02, 0x00]);
        assert_eq!(AuthenticatorData::parse(&bytes), Err(Error::TrailingBytes));
    }

    #[test]
    fn extensions_are_one_map_after_everything_else() {
        let mut bytes = header(UP | ED, 0);
        bytes.push(0xa0);
        let data = AuthenticatorData::parse(&bytes).expect("parse");
        assert_eq!(data.extensions, Some(ciborium::Value::Map(Vec::new())));
        let missing = header(UP | ED, 0);
        assert_eq!(AuthenticatorData::parse(&missing), Err(Error::Cbor));
        let mut not_a_map = header(UP | ED, 0);
        not_a_map.push(0x01);
        assert_eq!(AuthenticatorData::parse(&not_a_map), Err(Error::Cbor));
        bytes.push(0);
        assert_eq!(AuthenticatorData::parse(&bytes), Err(Error::TrailingBytes));
    }
}
