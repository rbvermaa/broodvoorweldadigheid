use std::fmt::Write as _;

/// The lowercase form of a UUID, or `None` for anything else.
#[must_use]
pub fn canonical_uuid(raw: &str) -> Option<String> {
    let lower = raw.to_ascii_lowercase();
    let groups: Vec<&str> = lower.split('-').collect();
    let lengths: Vec<usize> = groups.iter().map(|group| group.len()).collect();
    let hex = groups
        .iter()
        .all(|group| group.bytes().all(|b| b.is_ascii_hexdigit()));
    (hex && lengths == [8, 4, 4, 4, 12]).then_some(lower)
}

/// A random version 4 UUID for the dormant `oidc_sub` column of a new staff member.
#[must_use]
pub fn random_sub() -> String {
    let mut bytes: [u8; 16] = rand::random();
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    let hex = bytes.iter().fold(String::with_capacity(32), |mut hex, b| {
        let _ = write!(hex, "{b:02x}");
        hex
    });
    format!(
        "{}-{}-{}-{}-{}",
        &hex[0..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..32]
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn random_subs_are_canonical_version_4_uuids() {
        let sub = random_sub();
        assert_eq!(canonical_uuid(&sub).as_deref(), Some(sub.as_str()));
        assert_eq!(sub.as_bytes()[14], b'4');
        assert!(matches!(sub.as_bytes()[19], b'8' | b'9' | b'a' | b'b'));
        assert_ne!(random_sub(), sub);
    }
    #[test]
    fn only_uuids_are_canonical() {
        assert_eq!(
            canonical_uuid("0D2F1F9E-1111-2222-3333-444455556666").as_deref(),
            Some("0d2f1f9e-1111-2222-3333-444455556666")
        );
        for bad in [
            "bas",
            "",
            "0d2f1f9e-1111-2222-3333-44445555666",
            "0d2f1f9e11112222333344445555666600",
            "0d2f1f9e-1111-2222-3333-44445555666g",
            " 0d2f1f9e-1111-2222-3333-444455556666",
        ] {
            assert_eq!(canonical_uuid(bad), None, "{bad:?}");
        }
    }
}
