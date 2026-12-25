// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 World Tree Network Foundation and the Lightning Mesh contributors
// Lightning Mesh is dual-licensed (AGPL-3.0-or-later or commercial); see LICENSE
// and COMMERCIAL-LICENSE.md at the repository root.

//! A router's own HTTPS name, composed on the router.
//!
//! `<node-key-label>.<mesh-label>.<zone>`: the key label comes from the node
//! identity key, the mesh label from the guild the node is assigned to, and
//! the zone is configuration. Nobody writes the name down. The TLS listener
//! and the issuance loop both ask [`FrontDesk::name`], so they cannot
//! disagree, and the key that derives the name is the key that signs for it.
//!
//! A node with no guild has no name. That is the normal state of a node that
//! has not joined a house, and the HTTPS path stays off.

use std::{
    fmt, fs, io,
    path::{Path, PathBuf},
};

use ed25519_dalek::SigningKey;
use thiserror::Error;

use crate::{
    HttpsLabelKind,
    https_alias::{AliasError, https_zone},
    https_label::{house_mesh_label, https_label},
    tun::{HOUSE_GUILD_PATH, parse_house_guild_id},
};

/// Where `mjolnir-meshd` keeps the node identity seed on a router
/// (`mjolnir.meshd.secret_file`).
pub const DEFAULT_NODE_SECRET_PATH: &str = "/etc/mjolnir/secret";

/// The front desk name for this node key, house and zone. Pure: the one
/// place the three parts are put together.
pub fn front_desk_name(node_pubkey: &[u8; 32], guild_id: &[u8; 32], zone: &str) -> String {
    format!(
        "{}.{}.{zone}",
        https_label(HttpsLabelKind::Node, node_pubkey),
        house_mesh_label(guild_id)
    )
}

/// Why a node has no front desk name right now.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum NoName {
    /// No guild file, or not a guild id: the node is in no house.
    #[error("no house: the guild file is absent or malformed")]
    NoGuild,
    /// The node identity seed could not be read. Only the kind of failure is
    /// reported; file contents are never echoed.
    #[error("node identity key: {0}")]
    NodeKey(String),
}

/// A configured name that is not the one this node derives.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum NameMismatch {
    #[error("{name} is not a front desk name (<key label>.<mesh label>.<zone>)")]
    Shape { name: String },
    #[error("{name}: key label is not this node's ({expected})")]
    KeyLabel { name: String, expected: String },
    #[error("{name}: mesh label is not this node's house ({expected})")]
    MeshLabel { name: String, expected: String },
    #[error("{name}: zone is not the configured zone ({expected})")]
    Zone { name: String, expected: String },
}

/// Check a hand-written name against the derived one and say which part is
/// wrong. Names compare case-insensitively, as DNS does.
pub fn check_front_desk_name(configured: &str, derived: &str) -> Result<(), NameMismatch> {
    let configured = configured.trim().to_ascii_lowercase();
    if configured == derived {
        return Ok(());
    }
    let name = configured.clone();
    let mut want = derived.splitn(3, '.');
    let mut have = configured.splitn(3, '.');
    let (Some(want_key), Some(want_mesh), Some(want_zone)) =
        (want.next(), want.next(), want.next())
    else {
        unreachable!("a derived name always has three parts");
    };
    let (Some(key), Some(mesh), Some(zone)) = (have.next(), have.next(), have.next()) else {
        return Err(NameMismatch::Shape { name });
    };
    if key != want_key {
        return Err(NameMismatch::KeyLabel {
            name,
            expected: want_key.to_owned(),
        });
    }
    if mesh != want_mesh {
        return Err(NameMismatch::MeshLabel {
            name,
            expected: want_mesh.to_owned(),
        });
    }
    if zone != want_zone {
        return Err(NameMismatch::Zone {
            name,
            expected: want_zone.to_owned(),
        });
    }
    Err(NameMismatch::Shape { name })
}

/// Where a router's front desk name comes from: its identity seed, its guild
/// file, and the zone. The files are read on every call, so a guild that
/// appears or changes while the process runs is picked up on the next look.
#[derive(Clone, PartialEq, Eq)]
pub struct FrontDesk {
    node_secret_file: PathBuf,
    house_guild_file: PathBuf,
    zone: String,
}

impl fmt::Debug for FrontDesk {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FrontDesk")
            .field("node_secret_file", &self.node_secret_file)
            .field("house_guild_file", &self.house_guild_file)
            .field("zone", &self.zone)
            .finish()
    }
}

impl Default for FrontDesk {
    /// The router layout: `/etc/mjolnir/secret`, `/etc/mjolnir/house-guild-id`
    /// and the project zone.
    fn default() -> Self {
        Self {
            node_secret_file: DEFAULT_NODE_SECRET_PATH.into(),
            house_guild_file: HOUSE_GUILD_PATH.into(),
            zone: crate::https_alias::DEFAULT_HTTPS_ZONE.to_owned(),
        }
    }
}

impl FrontDesk {
    /// `zone` empty or `None` means the project zone. An invalid zone is
    /// refused here, once, rather than on every look, by the same check meshd
    /// applies to `mjolnir.https.zone`, so the two never disagree.
    pub fn new(
        node_secret_file: impl Into<PathBuf>,
        house_guild_file: impl Into<PathBuf>,
        zone: Option<&str>,
    ) -> Result<Self, AliasError> {
        Ok(Self {
            node_secret_file: node_secret_file.into(),
            house_guild_file: house_guild_file.into(),
            zone: https_zone(zone)?.to_owned(),
        })
    }

    pub fn zone(&self) -> &str {
        &self.zone
    }

    pub fn node_secret_file(&self) -> &Path {
        &self.node_secret_file
    }

    pub fn house_guild_file(&self) -> &Path {
        &self.house_guild_file
    }

    fn guild(&self) -> Result<[u8; 32], NoName> {
        fs::read_to_string(&self.house_guild_file)
            .ok()
            .as_deref()
            .and_then(parse_house_guild_id)
            .ok_or(NoName::NoGuild)
    }

    /// The node identity key: a 32-byte seed in lowercase hex, as
    /// `mjolnir-meshd` writes it.
    pub fn node_key(&self) -> Result<SigningKey, NoName> {
        let text = fs::read_to_string(&self.node_secret_file).map_err(|error| {
            NoName::NodeKey(match error.kind() {
                io::ErrorKind::NotFound => "not found".to_owned(),
                kind => kind.to_string(),
            })
        })?;
        decode_seed(text.trim())
            .map(|seed| SigningKey::from_bytes(&seed))
            .ok_or_else(|| NoName::NodeKey("not a 32-byte lowercase hex seed".to_owned()))
    }

    /// This node's front desk name right now. The guild is looked at first,
    /// so a node in no house never touches its identity seed.
    pub fn name(&self) -> Result<String, NoName> {
        self.identity().map(|(_, name)| name)
    }

    /// The name together with the key that owns it, for signing.
    pub fn identity(&self) -> Result<(SigningKey, String), NoName> {
        let guild = self.guild()?;
        let key = self.node_key()?;
        let name = front_desk_name(&key.verifying_key().to_bytes(), &guild, &self.zone);
        Ok((key, name))
    }
}

/// 64 lowercase hex digits to 32 bytes.
fn decode_seed(text: &str) -> Option<[u8; 32]> {
    let digit = |byte: u8| match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        _ => None,
    };
    let bytes = text.as_bytes();
    if bytes.len() != 64 {
        return None;
    }
    let mut seed = [0u8; 32];
    for (out, pair) in seed.iter_mut().zip(bytes.as_chunks::<2>().0) {
        *out = (digit(pair[0])? << 4) | digit(pair[1])?;
    }
    Some(seed)
}

#[cfg(test)]
mod tests {
    use super::*;

    // RFC 8032 test 1: public key d75a9801...f707511a, the shared fixture
    // whose node label is c5vttf3657cgyshy.
    const SEED: &str = "9d61b19deffd5a60ba844af492ec2cc44449c5697b326919703bac031cae7f60";
    const NAME: &str = "c5vttf3657cgyshy.qevsfcwk.mesh.worldtree.network";

    fn desk(dir: &Path, zone: Option<&str>) -> FrontDesk {
        FrontDesk::new(dir.join("secret"), dir.join("house-guild-id"), zone).unwrap()
    }

    #[test]
    fn front_desk_name_matches_the_worked_example() {
        let key = SigningKey::from_bytes(&decode_seed(SEED).unwrap());
        assert_eq!(
            front_desk_name(
                &key.verifying_key().to_bytes(),
                &[0x11; 32],
                "mesh.worldtree.network"
            ),
            NAME
        );
    }

    #[test]
    fn front_desk_has_no_name_without_a_guild_and_gains_one_when_it_appears() {
        let dir = tempfile::tempdir().unwrap();
        let desk = desk(dir.path(), None);
        // No guild: no name, and the seed is not even read.
        assert_eq!(desk.name(), Err(NoName::NoGuild));
        fs::write(dir.path().join("secret"), format!("{SEED}\n")).unwrap();
        assert_eq!(desk.name(), Err(NoName::NoGuild));
        fs::write(dir.path().join("house-guild-id"), "not a guild\n").unwrap();
        assert_eq!(desk.name(), Err(NoName::NoGuild));

        // The guild is assigned while the process runs: the next look has it.
        fs::write(dir.path().join("house-guild-id"), "11".repeat(32)).unwrap();
        assert_eq!(desk.name().unwrap(), NAME);
        let (key, name) = desk.identity().unwrap();
        assert_eq!(name, NAME);
        assert_eq!(
            https_label(HttpsLabelKind::Node, &key.verifying_key().to_bytes()),
            "c5vttf3657cgyshy"
        );

        // Reassigned: same key label, new house.
        fs::write(dir.path().join("house-guild-id"), "22".repeat(32)).unwrap();
        let moved = desk.name().unwrap();
        assert!(moved.starts_with("c5vttf3657cgyshy."));
        assert_ne!(moved, NAME);

        // Left the house.
        fs::remove_file(dir.path().join("house-guild-id")).unwrap();
        assert_eq!(desk.name(), Err(NoName::NoGuild));
    }

    #[test]
    fn front_desk_zone_is_configuration_and_validated() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("secret"), SEED).unwrap();
        fs::write(dir.path().join("house-guild-id"), "11".repeat(32)).unwrap();
        assert_eq!(desk(dir.path(), Some("")).name().unwrap(), NAME);
        assert_eq!(
            desk(dir.path(), Some("mesh.example.net")).name().unwrap(),
            "c5vttf3657cgyshy.qevsfcwk.mesh.example.net"
        );
        for bad in ["example", "-bad.example", "a..b", "Mesh.Example.Net"] {
            assert!(
                FrontDesk::new("/s", "/g", Some(bad)).is_err(),
                "accepted {bad}"
            );
        }
        assert_eq!(FrontDesk::default().zone(), "mesh.worldtree.network");
        assert_eq!(
            FrontDesk::default().node_secret_file(),
            Path::new("/etc/mjolnir/secret")
        );
    }

    #[test]
    fn front_desk_key_errors_never_echo_the_file() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("house-guild-id"), "11".repeat(32)).unwrap();
        let desk = desk(dir.path(), None);
        assert_eq!(desk.name(), Err(NoName::NodeKey("not found".into())));
        fs::write(dir.path().join("secret"), "SECRETSECRET").unwrap();
        let error = desk.name().unwrap_err().to_string();
        assert!(!error.contains("SECRET"), "{error}");
        assert!(!format!("{desk:?}").contains("SECRET"));
    }

    #[test]
    fn front_desk_hand_written_name_must_match_key_guild_and_zone() {
        assert_eq!(check_front_desk_name(NAME, NAME), Ok(()));
        assert_eq!(
            check_front_desk_name(&NAME.to_ascii_uppercase(), NAME),
            Ok(())
        );
        // Another node's key label (the same key's app label, here).
        assert!(matches!(
            check_front_desk_name("74m6o7vk72fhhy42.qevsfcwk.mesh.worldtree.network", NAME),
            Err(NameMismatch::KeyLabel { .. })
        ));
        // A house this node is not in.
        assert!(matches!(
            check_front_desk_name("c5vttf3657cgyshy.r54kslfk.mesh.worldtree.network", NAME),
            Err(NameMismatch::MeshLabel { .. })
        ));
        assert!(matches!(
            check_front_desk_name("c5vttf3657cgyshy.qevsfcwk.mesh.example.net", NAME),
            Err(NameMismatch::Zone { .. })
        ));
        assert!(matches!(
            check_front_desk_name("hello.mesh", NAME),
            Err(NameMismatch::Shape { .. })
        ));
        assert!(matches!(
            check_front_desk_name("n-c5vttf3657cgyshy.qevsfcwk.mesh.worldtree.network", NAME),
            Err(NameMismatch::KeyLabel { .. })
        ));
    }
}
