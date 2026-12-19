//! TLV8, the encoding of the pairing messages: a type byte, a length byte and up to 255 bytes;
//! a longer value goes in pieces of the same type one after the other.

pub const METHOD: u8 = 0x00;
pub const IDENTIFIER: u8 = 0x01;
pub const SALT: u8 = 0x02;
pub const PUBLIC_KEY: u8 = 0x03;
pub const PROOF: u8 = 0x04;
pub const ENCRYPTED_DATA: u8 = 0x05;
pub const STATE: u8 = 0x06;
pub const ERROR: u8 = 0x07;
pub const SIGNATURE: u8 = 0x0A;
pub const PERMISSIONS: u8 = 0x0B;
pub const SEPARATOR: u8 = 0xFF;

/// The pairing errors.
pub const ERROR_UNKNOWN: u8 = 0x01;
pub const ERROR_AUTHENTICATION: u8 = 0x02;
pub const ERROR_MAX_PEERS: u8 = 0x04;
pub const ERROR_MAX_TRIES: u8 = 0x05;
pub const ERROR_UNAVAILABLE: u8 = 0x06;
pub const ERROR_BUSY: u8 = 0x07;

/// The items as TLV8.
pub fn encode(items: &[(u8, &[u8])]) -> Vec<u8> {
    let mut out = Vec::new();
    for (kind, value) in items {
        if value.is_empty() {
            out.extend([*kind, 0]);
            continue;
        }
        for piece in value.chunks(255) {
            out.push(*kind);
            out.push(piece.len() as u8);
            out.extend(piece);
        }
    }
    out
}

/// The items of TLV8, pieces of one value joined.
pub fn decode(bytes: &[u8]) -> Result<Vec<(u8, Vec<u8>)>, String> {
    let mut out: Vec<(u8, Vec<u8>)> = Vec::new();
    let mut at = 0;
    let mut last_full = false;
    while at < bytes.len() {
        let kind = bytes[at];
        let length = *bytes.get(at + 1).ok_or("TLV8 ends in an item")? as usize;
        let value = bytes
            .get(at + 2..at + 2 + length)
            .ok_or("TLV8 ends in a value")?;
        match out.last_mut() {
            Some((previous, joined)) if *previous == kind && last_full => joined.extend(value),
            _ => out.push((kind, value.to_vec())),
        }
        last_full = length == 255;
        at += 2 + length;
    }
    Ok(out)
}

/// The first value of `kind`.
pub fn get(items: &[(u8, Vec<u8>)], kind: u8) -> Option<&[u8]> {
    items
        .iter()
        .find(|(k, _)| *k == kind)
        .map(|(_, v)| v.as_slice())
}

/// The state byte of a message.
pub fn state(items: &[(u8, Vec<u8>)]) -> Option<u8> {
    get(items, STATE).and_then(|v| v.first().copied())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_values_go_in_pieces_and_come_back_whole() {
        let long = vec![7u8; 600];
        let bytes = encode(&[
            (STATE, &[2]),
            (PUBLIC_KEY, &long),
            (SEPARATOR, &[]),
            (SALT, &[1, 2]),
        ]);
        assert_eq!(bytes.len(), 3 + (2 + 255) * 2 + 2 + 90 + 2 + 4);
        let items = decode(&bytes).unwrap();
        assert_eq!(state(&items), Some(2));
        assert_eq!(get(&items, PUBLIC_KEY).unwrap(), long.as_slice());
        assert_eq!(get(&items, SEPARATOR).unwrap(), &[] as &[u8]);
        assert_eq!(get(&items, SALT).unwrap(), &[1, 2]);
        // Two items of one kind with a separator stay two.
        let two = decode(&encode(&[
            (IDENTIFIER, b"a"),
            (SEPARATOR, &[]),
            (IDENTIFIER, b"b"),
        ]))
        .unwrap();
        assert_eq!(two.len(), 3);
        assert!(decode(&[STATE, 3, 1]).is_err());
    }
}
