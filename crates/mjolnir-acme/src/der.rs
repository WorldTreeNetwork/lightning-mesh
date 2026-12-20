// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 World Tree Network Foundation and the Lightning Mesh contributors
// Lightning Mesh is dual-licensed (AGPL-3.0-or-later or commercial); see LICENSE
// and COMMERCIAL-LICENSE.md at the repository root.

//! The handful of DER the issuance path needs: enough to write one PKCS#10
//! request and read the fields of an X.509 certificate. Definite lengths only.

pub(crate) const SEQUENCE: u8 = 0x30;
pub(crate) const SET: u8 = 0x31;
pub(crate) const INTEGER: u8 = 0x02;
pub(crate) const BIT_STRING: u8 = 0x03;
pub(crate) const OCTET_STRING: u8 = 0x04;
pub(crate) const OID: u8 = 0x06;
pub(crate) const BOOLEAN: u8 = 0x01;
pub(crate) const UTC_TIME: u8 = 0x17;
pub(crate) const GENERALIZED_TIME: u8 = 0x18;

/// Encode one tag-length-value.
pub(crate) fn tlv(tag: u8, value: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(value.len() + 6);
    out.push(tag);
    if value.len() < 128 {
        out.push(value.len() as u8);
    } else {
        let bytes = value.len().to_be_bytes();
        let skip = bytes.iter().take_while(|b| **b == 0).count();
        out.push(0x80 | (bytes.len() - skip) as u8);
        out.extend_from_slice(&bytes[skip..]);
    }
    out.extend_from_slice(value);
    out
}

pub(crate) fn concat(parts: &[&[u8]]) -> Vec<u8> {
    parts.concat()
}

/// Take the next TLV whatever its tag: `(tag, whole element, contents)`.
pub(crate) fn take_any<'a>(input: &mut &'a [u8]) -> Option<(u8, &'a [u8], &'a [u8])> {
    let bytes = *input;
    if bytes.len() < 2 {
        return None;
    }
    let (header, length) = if bytes[1] < 128 {
        (2, usize::from(bytes[1]))
    } else {
        let count = usize::from(bytes[1] & 0x7f);
        if count == 0 || count > 4 || bytes.len() < 2 + count {
            return None;
        }
        let mut length = 0usize;
        for byte in &bytes[2..2 + count] {
            length = (length << 8) | usize::from(*byte);
        }
        (2 + count, length)
    };
    let end = header
        .checked_add(length)
        .filter(|end| *end <= bytes.len())?;
    *input = &bytes[end..];
    Some((bytes[0], &bytes[..end], &bytes[header..end]))
}

/// Take the next TLV, requiring `tag`: `(whole element, contents)`.
pub(crate) fn take<'a>(input: &mut &'a [u8], tag: u8) -> Option<(&'a [u8], &'a [u8])> {
    let mut probe = *input;
    let (found, whole, contents) = take_any(&mut probe)?;
    if found != tag {
        return None;
    }
    *input = probe;
    Some((whole, contents))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn der_round_trips_short_and_long_lengths() {
        for len in [0usize, 1, 127, 128, 255, 256, 70_000] {
            let value = vec![0xab; len];
            let encoded = tlv(OCTET_STRING, &value);
            let mut input = encoded.as_slice();
            let (whole, contents) = take(&mut input, OCTET_STRING).unwrap();
            assert_eq!(whole, encoded.as_slice());
            assert_eq!(contents, value.as_slice());
            assert!(input.is_empty());
        }
    }

    #[test]
    fn der_refuses_truncated_indefinite_and_wrong_tag() {
        let encoded = tlv(SEQUENCE, &[1, 2, 3]);
        for end in 0..encoded.len() {
            assert!(take(&mut &encoded[..end], SEQUENCE).is_none());
        }
        assert!(take(&mut &[SEQUENCE, 0x80, 0, 0][..], SEQUENCE).is_none());
        let mut input = encoded.as_slice();
        assert!(take(&mut input, SET).is_none());
        assert_eq!(input, encoded.as_slice(), "a refused tag consumes nothing");
    }
}
