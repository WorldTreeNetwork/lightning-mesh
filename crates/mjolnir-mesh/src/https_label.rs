// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 World Tree Network Foundation and the Lightning Mesh contributors
// Lightning Mesh is dual-licensed (AGPL-3.0-or-later or commercial); see LICENSE
// and COMMERCIAL-LICENSE.md at the repository root.

//! Opaque DNS labels for HTTPS names: `<key-label>.<mesh-label>.<zone>`.
//!
//! Mirrored byte for byte in `hello-mesh-web/src/lib/https/label.ts`; both
//! sides are checked against the fixtures under that directory.

use crate::tun::house_ula_prefix;

const HTTPS_LABEL_BYTES: usize = 10;
const HTTPS_LABEL_LEN: usize = 16;
const MESH_LABEL_LEN: usize = 8;
const BASE32_ALPHABET: &[u8; 32] = b"abcdefghijklmnopqrstuvwxyz234567";

/// BLAKE3 key-derivation context for a router's node identity key.
pub const HTTPS_NODE_LABEL_CONTEXT: &str = "mjolnir/https/label/v1/node";
/// BLAKE3 key-derivation context for an app owner key.
pub const HTTPS_APP_LABEL_CONTEXT: &str = "mjolnir/https/label/v1/app";

/// The role a key plays in an HTTPS name. The role is part of the hash
/// input, so one 32-byte key used in both roles gives two unrelated labels
/// and a router front desk can never share a name with an app.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum HttpsLabelKind {
    /// A router front desk, named by the router's node identity key.
    Node,
    /// An app, named by its owner key.
    App,
}

impl HttpsLabelKind {
    pub const ALL: [Self; 2] = [Self::Node, Self::App];

    pub const fn context(self) -> &'static str {
        match self {
            Self::Node => HTTPS_NODE_LABEL_CONTEXT,
            Self::App => HTTPS_APP_LABEL_CONTEXT,
        }
    }
}

/// The opaque HTTPS DNS label of an Ed25519 public key in one role: lowercase
/// RFC 4648 base32, no padding, of the first 80 bits of
/// `blake3::derive_key(kind.context(), key)`. Sixteen characters.
pub fn https_label(kind: HttpsLabelKind, owner_pubkey: &[u8; 32]) -> String {
    let digest = blake3::derive_key(kind.context(), owner_pubkey);
    let label = base32_lower_no_pad(&digest[..HTTPS_LABEL_BYTES]);
    debug_assert_eq!(label.len(), HTTPS_LABEL_LEN);
    label
}

/// Every label a key can be named by, one per role. A name does not say
/// which role its key plays, so verifiers accept either, and the collision
/// history reserves both.
pub(crate) fn https_key_labels(owner_pubkey: &[u8; 32]) -> [String; 2] {
    HttpsLabelKind::ALL.map(|kind| https_label(kind, owner_pubkey))
}

/// The seam tests use to inject a label collision.
pub(crate) type KeyLabels = fn(&[u8; 32]) -> [String; 2];

/// Whether `label` has the shape of a key label (not whose it is).
pub fn is_https_key_label(label: &str) -> bool {
    label.len() == HTTPS_LABEL_LEN && label.bytes().all(|byte| BASE32_ALPHABET.contains(&byte))
}

/// Whether `label` has the shape of a house mesh label.
pub fn is_house_mesh_label(label: &str) -> bool {
    label.len() == MESH_LABEL_LEN && label.bytes().all(|byte| BASE32_ALPHABET.contains(&byte))
}

/// The mesh label of a house: lowercase base32 of the 40 bits that follow
/// `fd` in the house ULA `/48` (`house_ula_prefix`), which are the first five
/// bytes of `blake3("mjolnir/house/ula/v1" || guild_id)`. Eight characters.
/// The label and the prefix name the same house and change together.
pub fn house_mesh_label(guild_id: &[u8; 32]) -> String {
    let label = base32_lower_no_pad(&house_ula_prefix(guild_id).octets[1..6]);
    debug_assert_eq!(label.len(), MESH_LABEL_LEN);
    label
}

/// The mesh label for a `/etc/mjolnir/house-guild-id` body, or none when the
/// file is absent or malformed. A node with no house has no HTTPS names.
pub fn mesh_label_from_guild_text(guild_text: Option<&str>) -> Option<String> {
    crate::tun::parse_house_guild_id(guild_text?)
        .as_ref()
        .map(house_mesh_label)
}

fn base32_lower_no_pad(bytes: &[u8]) -> String {
    let mut label = String::with_capacity(bytes.len() * 8 / 5);
    let mut accumulator = 0_u16;
    let mut bits = 0_u8;

    for &byte in bytes {
        accumulator = (accumulator << 8) | u16::from(byte);
        bits += 8;

        while bits >= 5 {
            bits -= 5;
            let index = usize::from((accumulator >> bits) & 0x1f);
            label.push(char::from(BASE32_ALPHABET[index]));

            let mask = if bits == 0 { 0 } else { (1_u16 << bits) - 1 };
            accumulator &= mask;
        }
    }

    debug_assert_eq!(bits, 0, "label inputs are whole 40-bit groups");
    label
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde::Deserialize;

    #[derive(Deserialize)]
    struct LabelFixture {
        name: String,
        kind: String,
        owner_pubkey_hex: String,
        label: String,
    }

    #[derive(Deserialize)]
    struct MeshLabelFixture {
        name: String,
        guild_id_hex: String,
        house_prefix_hex: String,
        label: String,
    }

    fn decode_32(hex: &str) -> [u8; 32] {
        crate::tun::parse_house_guild_id(hex).expect("fixture must be 64 hex digits")
    }

    fn lower_hex(bytes: &[u8]) -> String {
        bytes.iter().map(|byte| format!("{byte:02x}")).collect()
    }

    fn label_fixtures() -> Vec<LabelFixture> {
        serde_json::from_str(include_str!(
            "../../../hello-mesh-web/src/lib/https/fixtures/labels.json"
        ))
        .expect("shared HTTPS label fixtures must be valid JSON")
    }

    #[test]
    fn https_label_matches_shared_fixtures() {
        let fixtures = label_fixtures();
        assert!(!fixtures.is_empty());
        for fixture in fixtures {
            let kind = match fixture.kind.as_str() {
                "node" => HttpsLabelKind::Node,
                "app" => HttpsLabelKind::App,
                other => panic!("unknown fixture kind {other}"),
            };
            let actual = https_label(kind, &decode_32(&fixture.owner_pubkey_hex));
            assert_eq!(actual, fixture.label, "fixture: {}", fixture.name);
            assert!(is_https_key_label(&actual), "fixture: {}", fixture.name);
        }
    }

    #[test]
    fn https_label_node_and_app_differ_for_the_same_key() {
        for fixture in label_fixtures() {
            let key = decode_32(&fixture.owner_pubkey_hex);
            let [node, app] = https_key_labels(&key);
            assert_ne!(node, app, "fixture: {}", fixture.name);
            assert_eq!(node, https_label(HttpsLabelKind::Node, &key));
            assert_eq!(app, https_label(HttpsLabelKind::App, &key));
        }
    }

    #[test]
    fn https_label_is_not_the_plain_hash_of_the_key() {
        // The undomained hash also feeds the app ULA interface id; a label
        // must not hand out those bits.
        let key = [0x11; 32];
        let plain = base32_lower_no_pad(&blake3::hash(&key).as_bytes()[..HTTPS_LABEL_BYTES]);
        assert!(!https_key_labels(&key).contains(&plain));
    }

    #[test]
    fn https_mesh_label_matches_shared_fixtures_and_the_house_prefix() {
        let fixtures: Vec<MeshLabelFixture> = serde_json::from_str(include_str!(
            "../../../hello-mesh-web/src/lib/https/fixtures/mesh-labels.json"
        ))
        .expect("shared mesh label fixtures must be valid JSON");
        assert!(!fixtures.is_empty());
        for fixture in fixtures {
            let guild = decode_32(&fixture.guild_id_hex);
            let prefix = house_ula_prefix(&guild).octets;
            assert_eq!(prefix[0], 0xfd, "fixture: {}", fixture.name);
            assert_eq!(
                lower_hex(&prefix[1..6]),
                fixture.house_prefix_hex,
                "fixture: {}",
                fixture.name
            );
            let label = house_mesh_label(&guild);
            assert_eq!(label, fixture.label, "fixture: {}", fixture.name);
            assert_eq!(label.len(), MESH_LABEL_LEN, "fixture: {}", fixture.name);
        }
    }

    #[test]
    fn https_mesh_label_follows_the_guild_file() {
        let raw = "11".repeat(32);
        assert_eq!(
            mesh_label_from_guild_text(Some(&format!("  {raw}\n"))).as_deref(),
            Some("qevsfcwk")
        );
        assert_eq!(mesh_label_from_guild_text(None), None);
        assert_eq!(mesh_label_from_guild_text(Some("")), None);
        assert_eq!(mesh_label_from_guild_text(Some("not-a-guild")), None);
    }
}
