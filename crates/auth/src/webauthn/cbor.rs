use ciborium::Value;

use super::Error;

/// Decodes one CBOR item from the front of `input` and leaves the rest in it.
pub fn decode(input: &mut &[u8]) -> Result<Value, Error> {
    ciborium::de::from_reader(input).map_err(|_| Error::Cbor)
}

pub fn map_entries(value: &Value) -> Result<&[(Value, Value)], Error> {
    match value {
        Value::Map(entries) => Ok(entries),
        _ => Err(Error::Cbor),
    }
}

pub fn int_key(value: &Value) -> Option<i64> {
    match value {
        Value::Integer(i) => i64::try_from(i128::from(*i)).ok(),
        _ => None,
    }
}

/// The value under each text key in `wanted`; any key twice is refused.
pub fn text_fields<'a, const N: usize>(
    value: &'a Value,
    wanted: [&str; N],
) -> Result<[Option<&'a Value>; N], Error> {
    let mut found = [None; N];
    let mut seen = std::collections::BTreeSet::new();
    for (key, value) in map_entries(value)? {
        let Value::Text(key) = key else {
            return Err(Error::Cbor);
        };
        if !seen.insert(key.as_str()) {
            return Err(Error::Cbor);
        }
        if let Some(index) = wanted.iter().position(|w| w == key) {
            found[index] = Some(value);
        }
    }
    Ok(found)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decode_leaves_the_bytes_after_the_item() {
        // {1: 2} followed by 0xff 0x00.
        let bytes = [0xa1, 0x01, 0x02, 0xff, 0x00];
        let mut rest = &bytes[..];
        let value = decode(&mut rest).expect("map");
        assert_eq!(map_entries(&value).expect("entries").len(), 1);
        assert_eq!(rest, &[0xff, 0x00]);
    }

    #[test]
    fn truncated_input_is_an_error() {
        let mut rest: &[u8] = &[0xa1, 0x01];
        assert!(matches!(decode(&mut rest), Err(Error::Cbor)));
    }

    #[test]
    fn duplicate_text_keys_are_refused() {
        // {"a": 1, "a": 2}
        let bytes = [0xa2, 0x61, b'a', 0x01, 0x61, b'a', 0x02];
        let value = decode(&mut &bytes[..]).expect("map");
        assert!(matches!(text_fields(&value, ["a"]), Err(Error::Cbor)));
    }
}
