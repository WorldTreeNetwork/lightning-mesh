// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 World Tree Network Foundation and the Lightning Mesh contributors
// Lightning Mesh is dual-licensed (AGPL-3.0-or-later or commercial); see LICENSE
// and COMMERCIAL-LICENSE.md at the repository root.

//! From no certificate to an installed, renewed one, on one machine.
//!
//! This covers the case where the serving host is itself the gateway and
//! runs the DNS gate in-process: it holds the TLS key, signs the issuance
//! authorization with the owner key it was given, talks to the issuer, and
//! publishes the challenge through a locally configured DNS provider.
//!
//! It does not cover a host that reaches the issuer through another node, or
//! a DNS adapter run by someone else. Those two hops carry the same
//! [`CourierPayload`] but have no wire protocol yet.
//!
//! The hostname is not configuration. Each pass asks the node's
//! [`FrontDesk`] for it (node key, guild, zone), so a node with no guild
//! makes no attempt, and a guild that appears or changes is picked up on the
//! next pass. The key that derives the name is the key that signs for it.

use std::{
    collections::BTreeSet,
    fs, io,
    path::{Path, PathBuf},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use ed25519_dalek::SigningKey;
use mjolnir_mesh::{
    https_acme::{AcmeClient, CourierPayload},
    https_dns::{ChallengeTxtRecord, ChallengeTxtWriter, DnsChallengeGate},
    https_front_desk::{FrontDesk, NoName, check_front_desk_name},
};
use ring::rand::{SecureRandom, SystemRandom};
use serde::Deserialize;
use serde_json::{Value, json};
use thiserror::Error;

use crate::{
    cert::{CertInfo, HostKey},
    challtestsrv::ChalltestsrvTxtWriter,
    cloudflare::CloudflareTxtWriter,
    directory::{DirectoryConfig, DirectoryError, HttpsDirectory},
    install::{self, TlsPaths},
    jws::{AccountKey, ExternalAccountBinding},
    renew::{Decision, Hold, Installed, RENEWAL_INFO_INTERVAL_SECS, Reason, RenewalState, decide},
};

/// Authorization and order polls per attempt before giving up.
const MAX_POLLS: usize = 40;
/// How long the owner-signed authorization stays usable. The gate allows an
/// hour; one attempt needs minutes.
const AUTHORIZATION_LIFETIME_SECS: u64 = 15 * 60;
/// Before this (2023-11-14) the clock has plainly not been set. A router has
/// no battery clock and boots in the past until NTP answers.
const EARLIEST_SANE_CLOCK: u64 = 1_700_000_000;

fn default_tls_cert() -> PathBuf {
    "/etc/mjolnir/hello.crt".into()
}
fn default_tls_key() -> PathBuf {
    "/etc/mjolnir/hello.key".into()
}
fn default_account_key() -> PathBuf {
    "/etc/mjolnir/https/acme-account.p8".into()
}
fn default_state() -> PathBuf {
    "/etc/mjolnir/https/state.json".into()
}
fn default_status() -> PathBuf {
    "/var/run/mjolnir/https-names.json".into()
}

/// The JSON configuration file. It names files that hold secrets; it holds
/// none itself. It does not hold the name, the zone or the owner key: those
/// come from the node's [`FrontDesk`].
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NodeConfig {
    /// Optional, and never a source: a name written here must equal the one
    /// the node derives (node key, guild, zone), or nothing is issued. Kept
    /// so a config written before names were derived fails loudly instead of
    /// issuing for a stale name.
    #[serde(default)]
    pub fqdn: Option<String>,
    /// The issuer's ACME directory URL. There is no built-in default.
    pub directory_url: String,
    pub dns: DnsConfig,
    #[serde(default = "default_account_key")]
    pub account_key_file: PathBuf,
    #[serde(default = "default_tls_cert")]
    pub tls_cert: PathBuf,
    #[serde(default = "default_tls_key")]
    pub tls_key: PathBuf,
    #[serde(default = "default_state")]
    pub state_file: PathBuf,
    #[serde(default = "default_status")]
    pub status_file: PathBuf,
    #[serde(default)]
    pub contacts: Vec<String>,
    #[serde(default)]
    pub external_account_binding: Option<BindingConfig>,
    /// Extra PEM trust anchors for the issuer's endpoint (private or test CA).
    #[serde(default)]
    pub extra_roots_file: Option<PathBuf>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BindingConfig {
    pub key_id: String,
    pub hmac_key_file: PathBuf,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "provider", rename_all = "lowercase", deny_unknown_fields)]
pub enum DnsConfig {
    Cloudflare {
        zone_id: String,
        token_file: PathBuf,
        #[serde(default)]
        propagation_wait_secs: Option<u64>,
    },
    /// Pebble's challenge test server on loopback. Test runs only.
    Challtestsrv { management_url: String },
}

#[derive(Debug, Error)]
pub enum NodeError {
    #[error("HTTPS issuance config {0}: {1}")]
    Config(PathBuf, String),
}

/// The DNS provider chosen by configuration, behind the one trait.
enum Writer {
    Cloudflare(Box<CloudflareTxtWriter>),
    Challtestsrv(ChalltestsrvTxtWriter),
}

impl ChallengeTxtWriter for Writer {
    type Error = String;

    fn write_txt(&mut self, record: &ChallengeTxtRecord) -> Result<(), Self::Error> {
        match self {
            Self::Cloudflare(writer) => writer.write_txt(record).map_err(|e| e.to_string()),
            Self::Challtestsrv(writer) => writer.write_txt(record),
        }
    }

    fn remove_txt(&mut self, record: &ChallengeTxtRecord) -> Result<(), Self::Error> {
        match self {
            Self::Cloudflare(writer) => writer.remove_txt(record).map_err(|e| e.to_string()),
            Self::Challtestsrv(writer) => writer.remove_txt(record),
        }
    }
}

/// What one pass did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    Issued {
        reason: Reason,
        not_after: u64,
    },
    Waiting {
        until: u64,
        hold: Hold,
    },
    /// The issuer could not be reached. Normal on a mesh without a gateway;
    /// not counted as a renewal failure.
    Offline,
    /// The system clock is not set yet.
    ClockUnset,
    /// The node has no front desk name (no guild, or no readable identity
    /// key). Nothing was attempted and nothing is counted as failing.
    NoName(NoName),
    /// The configured `fqdn` is not the name this node derives. Nothing is
    /// issued until the configuration is fixed or the line removed.
    NameRefused(String),
    Failed(String),
}

pub struct Node {
    config: NodeConfig,
    front_desk: FrontDesk,
    /// The name the status record was last written for, so a name the node
    /// no longer has (guild changed or removed) is taken out of the record.
    published: Option<String>,
    /// When the issuer's renewal information was last read (Unix seconds).
    renewal_info_checked: Option<u64>,
    issuer_asked: bool,
}

pub fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs())
}

impl Node {
    pub fn load(path: &Path, front_desk: FrontDesk) -> Result<Self, NodeError> {
        let invalid = |detail: String| NodeError::Config(path.to_owned(), detail);
        let bytes = fs::read(path).map_err(|error| invalid(error.to_string()))?;
        let config: NodeConfig =
            serde_json::from_slice(&bytes).map_err(|error| invalid(error.to_string()))?;
        if config.directory_url.is_empty() {
            return Err(invalid("directory_url is required".into()));
        }
        Ok(Self::new(config, front_desk))
    }

    pub fn new(config: NodeConfig, front_desk: FrontDesk) -> Self {
        Self {
            config,
            front_desk,
            published: None,
            renewal_info_checked: None,
            issuer_asked: false,
        }
    }

    pub fn config(&self) -> &NodeConfig {
        &self.config
    }

    pub fn front_desk(&self) -> &FrontDesk {
        &self.front_desk
    }

    /// The name to work on this pass, with the key that owns it.
    fn identity(&self) -> Result<(SigningKey, String), Outcome> {
        let (key, name) = self.front_desk.identity().map_err(Outcome::NoName)?;
        if let Some(configured) = &self.config.fqdn {
            check_front_desk_name(configured, &name)
                .map_err(|mismatch| Outcome::NameRefused(mismatch.to_string()))?;
        }
        Ok((key, name))
    }

    fn paths(&self) -> TlsPaths {
        TlsPaths {
            cert: self.config.tls_cert.clone(),
            key: self.config.tls_key.clone(),
        }
    }

    fn state(&self) -> RenewalState {
        fs::read(&self.config.state_file)
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default()
    }

    fn save_state(&self, state: &RenewalState) {
        let bytes = serde_json::to_vec(state).expect("state serializes");
        if let Err(error) = install::write_private(&self.config.state_file, &bytes) {
            tracing::warn!(%error, "could not persist HTTPS renewal state");
        }
    }

    /// Keep this name's entry in the record `https_status` reads. Other
    /// names' entries are left alone. The status directory is usually a
    /// tmpfs, so this is rewritten on every pass.
    fn write_status(
        &mut self,
        fqdn: Option<&str>,
        installed: Option<&CertInfo>,
        state: &RenewalState,
    ) {
        let mut records: Vec<Value> = fs::read(&self.config.status_file)
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default();
        let before = records.len();
        // This name's entry, and the entry of any name this node had before:
        // the one this process last wrote, or (after a restart) any other
        // name under this node's key label, i.e. a house it has left.
        let key_label = fqdn.and_then(|name| name.split('.').next());
        records.retain(|record| {
            record["fqdn"].as_str().is_none_or(|name| {
                Some(name) != fqdn
                    && Some(name) != self.published.as_deref()
                    && name.split('.').next() != key_label
            })
        });
        if fqdn.is_none() && records.len() == before {
            // No name and nothing of ours to take out: leave the file alone.
            return;
        }
        self.published = fqdn.map(str::to_owned);
        if let (Some(fqdn), Some(leaf)) = (fqdn, installed) {
            records.push(json!({
                "fqdn": fqdn,
                "not_after": leaf.not_after,
                "last_renewal_failed": state.failing(),
            }));
        }
        let bytes = serde_json::to_vec(&records).expect("status serializes");
        if let Err(error) = install::write_public(&self.config.status_file, &bytes) {
            tracing::warn!(%error, "could not write HTTPS status record");
        }
    }

    fn connect(&self) -> Result<HttpsDirectory, DirectoryError> {
        let config = &self.config;
        let local = |what: &str, error: io::Error| {
            DirectoryError::Protocol(format!("{what}: {}", error.kind()))
        };
        let mut directory = DirectoryConfig::new(config.directory_url.clone());
        directory.contacts = config.contacts.clone();
        if let Some(path) = &config.extra_roots_file {
            directory.extra_roots_pem =
                Some(fs::read(path).map_err(|e| local("extra roots file", e))?);
        }
        if let Some(binding) = &config.external_account_binding {
            directory.external_account_binding = Some(
                ExternalAccountBinding::from_file(binding.key_id.clone(), &binding.hmac_key_file)
                    .map_err(|e| local("external account binding key file", e))?,
            );
        }
        let key = AccountKey::load_or_create(&config.account_key_file)
            .map_err(|e| local("ACME account key file", e))?;
        HttpsDirectory::connect(directory, key)
    }

    fn writer(&self) -> Result<Writer, String> {
        Ok(match &self.config.dns {
            DnsConfig::Cloudflare {
                zone_id,
                token_file,
                propagation_wait_secs,
            } => {
                let mut writer = CloudflareTxtWriter::from_token_file(zone_id, token_file)
                    .map_err(|error| error.to_string())?;
                if let Some(seconds) = propagation_wait_secs {
                    writer.set_propagation_wait(Duration::from_secs(*seconds));
                }
                Writer::Cloudflare(Box::new(writer))
            }
            DnsConfig::Challtestsrv { management_url } => Writer::Challtestsrv(
                ChalltestsrvTxtWriter::new(management_url).map_err(|error| error.to_string())?,
            ),
        })
    }

    /// One whole order. Returns the installed leaf, or the error text and
    /// any hold the issuer asked for. `owner` is the key `fqdn` derives from.
    fn issue(
        &self,
        mut directory: HttpsDirectory,
        owner: SigningKey,
        fqdn: &str,
        replacing: Option<&CertInfo>,
        now: u64,
    ) -> Result<CertInfo, (String, Option<u64>)> {
        let plain = |error: String| (error, None);
        let writer = self.writer().map_err(plain)?;
        let mut gate = DnsChallengeGate::new(self.front_desk.zone().to_owned(), writer)
            .map_err(|error| plain(error.to_string()))?;

        directory.set_replaces(replacing);
        let mut client = AcmeClient::new(directory, MAX_POLLS);
        let hold = |client: &AcmeClient<HttpsDirectory>| {
            client
                .transport()
                .last_problem()
                .filter(|problem| problem.is_rate_limited())
                .and_then(|problem| problem.retry_after)
        };
        let prepared = client
            .prepare(fqdn)
            .map_err(|error| (error.to_string(), hold(&client)))?;

        // A fresh TLS key per certificate. It goes to this host's disk and
        // nowhere else; the client and the gate see only the CSR.
        let host_key = HostKey::generate().map_err(|error| plain(error.to_string()))?;
        let csr = host_key
            .csr_der(fqdn)
            .map_err(|error| plain(error.to_string()))?;
        let mut nonce = [0u8; 16];
        SystemRandom::new()
            .fill(&mut nonce)
            .map_err(|_| plain("no system randomness".into()))?;
        let authorization = prepared
            .authorization(
                &csr,
                data_encoding::HEXLOWER.encode(&nonce),
                now + AUTHORIZATION_LIFETIME_SECS,
            )
            .map_err(|error| plain(error.to_string()))?;
        let payload = CourierPayload::sign(&authorization, csr, &owner)
            .map_err(|error| plain(error.to_string()))?;
        drop(owner);

        // The gate lives for this one order, so its replay history starts
        // empty: the nonce above was drawn a moment ago on this machine.
        let chain = client
            .complete(
                prepared,
                &payload,
                &mut gate,
                now,
                &BTreeSet::new(),
                &BTreeSet::new(),
            )
            .map_err(|error| (error.to_string(), hold(&client)))?;
        install::install(&self.paths(), &chain, &host_key, fqdn, now)
            .map_err(|error| plain(error.to_string()))
    }

    /// Look, decide, and act once. `now` is Unix seconds.
    pub fn run_once(&mut self, now: u64) -> Outcome {
        if now < EARLIEST_SANE_CLOCK {
            return Outcome::ClockUnset;
        }
        let (owner, fqdn) = match self.identity() {
            Ok(identity) => identity,
            Err(outcome) => {
                // No name, or a refused one: show no certificate for a name
                // this node does not have, and ask nobody for anything.
                self.write_status(None, None, &RenewalState::default());
                return outcome;
            }
        };
        let mut state = self.state();
        let installed = install::installed(&self.paths(), &fqdn);
        self.write_status(Some(&fqdn), installed.as_ref(), &state);
        let view = installed.as_ref().map(|leaf| Installed {
            not_before: leaf.not_before,
            not_after: leaf.not_after,
        });

        // A young certificate is left alone unless the issuer asks for it
        // back early. Ask every few hours, not every pass.
        let mut directory = None;
        let mut decision = decide(now, view, &state, self.issuer_asked);
        if let (
            Decision::Wait {
                hold: Hold::Fresh, ..
            },
            Some(leaf),
        ) = (decision, installed.as_ref())
            && self
                .renewal_info_checked
                .is_none_or(|at| now.saturating_sub(at) >= RENEWAL_INFO_INTERVAL_SECS)
        {
            self.renewal_info_checked = Some(now);
            if let Ok(mut connected) = self.connect() {
                if let Ok(window) = connected.renewal_info(leaf) {
                    self.issuer_asked = window.has_started(now);
                }
                directory = Some(connected);
            }
            decision = decide(now, view, &state, self.issuer_asked);
        }
        let reason = match decision {
            Decision::Wait { until, hold } => return Outcome::Waiting { until, hold },
            Decision::Issue(reason) => reason,
        };

        let directory = match directory.map(Ok).unwrap_or_else(|| self.connect()) {
            Ok(directory) => directory,
            Err(error) if error.is_unreachable() => return Outcome::Offline,
            Err(error) => {
                let hold = match &error {
                    DirectoryError::Problem(problem) if problem.is_rate_limited() => {
                        problem.retry_after
                    }
                    _ => None,
                };
                return self.fail(
                    &fqdn,
                    &mut state,
                    installed.as_ref(),
                    now,
                    error.to_string(),
                    hold,
                );
            }
        };
        tracing::info!(%fqdn, ?reason, "requesting HTTPS certificate");
        match self.issue(directory, owner, &fqdn, installed.as_ref(), now) {
            Ok(leaf) => {
                state.record_success(now);
                self.issuer_asked = false;
                self.renewal_info_checked = None;
                self.save_state(&state);
                self.write_status(Some(&fqdn), Some(&leaf), &state);
                tracing::info!(
                    %fqdn,
                    not_after = leaf.not_after,
                    "HTTPS certificate installed"
                );
                Outcome::Issued {
                    reason,
                    not_after: leaf.not_after,
                }
            }
            Err((error, hold)) => {
                self.fail(&fqdn, &mut state, installed.as_ref(), now, error, hold)
            }
        }
    }

    fn fail(
        &mut self,
        fqdn: &str,
        state: &mut RenewalState,
        installed: Option<&CertInfo>,
        now: u64,
        error: String,
        issuer_hold: Option<u64>,
    ) -> Outcome {
        state.record_failure(now, &error, issuer_hold);
        self.save_state(state);
        self.write_status(Some(fqdn), installed, state);
        tracing::warn!(
            %fqdn,
            %error,
            retry_not_before = state.retry_not_before,
            "HTTPS certificate request failed"
        );
        Outcome::Failed(error)
    }

    /// Run passes forever, sleeping between them.
    pub fn run_forever(&mut self) -> ! {
        loop {
            let now = unix_now();
            let pause = match self.run_once(now) {
                // Wake at least hourly: it is cheap, and it notices a clock
                // that jumped and re-reads renewal information on schedule.
                Outcome::Waiting { until, .. } => until.saturating_sub(now).clamp(60, 3600),
                Outcome::Offline => 600,
                // A guild may be assigned at any time; look again soon.
                Outcome::ClockUnset | Outcome::NoName(_) => 60,
                Outcome::NameRefused(_) => 3600,
                Outcome::Issued { .. } | Outcome::Failed(_) => 300,
            };
            std::thread::sleep(Duration::from_secs(pause));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cert::{fixtures::self_signed, pem};

    // RFC 8032 test 1 seed (node label c5vttf3657cgyshy) in guild 11 x 32
    // (mesh label qevsfcwk), zone mesh.example.net.
    const SEED: &str = "9d61b19deffd5a60ba844af492ec2cc44449c5697b326919703bac031cae7f60";
    const GUILD: &str = "1111111111111111111111111111111111111111111111111111111111111111";
    const NAME: &str = "c5vttf3657cgyshy.qevsfcwk.mesh.example.net";
    // Inside the fixture certificate's validity (2025-01-02 .. 2025-04-02).
    const NOW: u64 = 1_735_790_400 + 86_400;

    fn front_desk(dir: &Path) -> FrontDesk {
        FrontDesk::new(
            dir.join("secret"),
            dir.join("house-guild-id"),
            Some("mesh.example.net"),
        )
        .unwrap()
    }

    /// A node with its identity key and a house, configured with `extra`.
    fn node_with(dir: &Path, directory_url: &str, extra: Value) -> Node {
        fs::write(dir.join("secret"), format!("{SEED}\n")).unwrap();
        fs::write(dir.join("house-guild-id"), GUILD).unwrap();
        let mut config = json!({
            "directory_url": directory_url,
            "dns": {"provider": "challtestsrv", "management_url": "http://127.0.0.1:1"},
            "account_key_file": dir.join("account.p8"),
            "tls_cert": dir.join("hello.crt"),
            "tls_key": dir.join("hello.key"),
            "state_file": dir.join("state.json"),
            "status_file": dir.join("var/run/mjolnir/https-names.json"),
        });
        for (key, value) in extra.as_object().unwrap() {
            config[key] = value.clone();
        }
        let path = dir.join("https.json");
        fs::write(&path, config.to_string()).unwrap();
        Node::load(&path, front_desk(dir)).unwrap()
    }

    fn node(dir: &Path, directory_url: &str) -> Node {
        node_with(dir, directory_url, json!({}))
    }

    fn install_fixture(node: &Node) -> CertInfo {
        let key = HostKey::generate().unwrap();
        let chain = pem(
            "CERTIFICATE",
            &self_signed(&key, NAME, "250102040000Z", "20250402040000Z"),
        );
        install::install(&node.paths(), chain.as_bytes(), &key, NAME, NOW).unwrap()
    }

    fn status(node: &Node) -> Value {
        serde_json::from_slice(&fs::read(&node.config.status_file).unwrap()).unwrap()
    }

    /// A loopback port nothing listens on.
    fn dead_url() -> String {
        let port = std::net::TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        format!("https://127.0.0.1:{port}/dir")
    }

    #[test]
    fn node_config_requires_an_explicit_issuer_and_rejects_unknown_keys() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("https.json");
        let base = json!({
            "directory_url": "https://ca.example/dir",
            "dns": {"provider": "cloudflare", "zone_id": "abc", "token_file": "/t"},
        });
        fs::write(&path, base.to_string()).unwrap();
        let node = Node::load(&path, FrontDesk::default()).unwrap();
        assert_eq!(node.config.tls_cert, Path::new("/etc/mjolnir/hello.crt"));
        assert_eq!(node.config.tls_key, Path::new("/etc/mjolnir/hello.key"));
        assert_eq!(
            node.config.status_file,
            Path::new("/var/run/mjolnir/https-names.json")
        );

        let mut without_issuer = base.clone();
        without_issuer
            .as_object_mut()
            .unwrap()
            .remove("directory_url");
        fs::write(&path, without_issuer.to_string()).unwrap();
        assert!(
            Node::load(&path, FrontDesk::default()).is_err(),
            "no built-in issuer default"
        );

        // A secret pasted into the config, instead of a file path, is refused.
        let mut inline_token = base.clone();
        inline_token["dns"]["token"] = json!("secret");
        fs::write(&path, inline_token.to_string()).unwrap();
        assert!(Node::load(&path, FrontDesk::default()).is_err());
        assert!(Node::load(&dir.path().join("absent.json"), FrontDesk::default()).is_err());

        // The name, the zone and the owner key are not configuration any
        // more; a config that still names the zone or the key is refused.
        for (key, value) in [
            ("zone", json!("mesh.example.net")),
            ("owner_key_file", json!("/etc/mjolnir/secret")),
        ] {
            let mut stale = base.clone();
            stale[key] = value;
            fs::write(&path, stale.to_string()).unwrap();
            assert!(Node::load(&path, FrontDesk::default()).is_err(), "{key}");
        }
    }

    #[test]
    fn node_offline_is_not_a_failure_and_publishes_no_record_without_a_certificate() {
        let dir = tempfile::tempdir().unwrap();
        let mut node = node(dir.path(), &dead_url());
        assert_eq!(node.run_once(NOW), Outcome::Offline);
        assert_eq!(status(&node), json!([]));
        assert!(!node.config.state_file.exists(), "no failure was recorded");
        assert_eq!(node.run_once(0), Outcome::ClockUnset);
    }

    #[test]
    fn node_young_certificate_waits_and_its_status_record_survives_other_names() {
        let dir = tempfile::tempdir().unwrap();
        let mut node = node(dir.path(), &dead_url());
        let leaf = install_fixture(&node);
        fs::create_dir_all(node.config.status_file.parent().unwrap()).unwrap();
        fs::write(
            &node.config.status_file,
            json!([
                {"fqdn": "app.mesh.example.net", "not_after": 5, "last_renewal_failed": false},
                {"fqdn": NAME, "not_after": 1, "last_renewal_failed": true},
            ])
            .to_string(),
        )
        .unwrap();

        // Offline: the renewal-information check fails quietly and the young
        // certificate simply waits out the floor.
        assert_eq!(
            node.run_once(NOW),
            Outcome::Waiting {
                until: leaf.not_before + crate::renew::RENEW_FLOOR_SECS,
                hold: Hold::Fresh
            }
        );
        assert_eq!(
            status(&node),
            json!([
                {"fqdn": "app.mesh.example.net", "not_after": 5, "last_renewal_failed": false},
                {"fqdn": NAME, "not_after": leaf.not_after, "last_renewal_failed": false},
            ])
        );
        // The loader mjolnir-meshd uses reads exactly this record.
        let names = mjolnir_mesh::https_status::load_https_names(dir.path(), NOW);
        assert!(
            names.iter().any(|name| name.fqdn == NAME
                && name.state == mjolnir_mesh::https_status::HttpsState::Ok)
        );

        // Past the floor and still offline: due, but offline is not failing.
        assert_eq!(node.run_once(NOW + 8 * 86_400), Outcome::Offline);
        assert_eq!(status(&node)[1]["last_renewal_failed"], false);
    }

    #[test]
    fn node_failure_is_recorded_shown_as_failing_and_backs_off() {
        let dir = tempfile::tempdir().unwrap();
        // Plain HTTP to a non-loopback host: refused before any request.
        let mut node = node(dir.path(), "http://ca.example/dir");
        install_fixture(&node);
        let later = NOW + 8 * 86_400;
        assert!(matches!(node.run_once(later), Outcome::Failed(_)));
        let state = node.state();
        assert_eq!(state.failures, 1);
        assert_eq!(state.retry_not_before, Some(later + 900));
        assert_eq!(status(&node)[0]["last_renewal_failed"], true);
        assert_eq!(
            node.run_once(later + 60),
            Outcome::Waiting {
                until: later + 900,
                hold: Hold::Backoff
            }
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&node.config.state_file)
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o600);
        }
    }

    #[test]
    fn node_without_a_guild_makes_no_attempt_and_a_guild_appearing_later_brings_the_name_up() {
        let dir = tempfile::tempdir().unwrap();
        // The issuer URL is plain HTTP to a non-loopback host, which fails at
        // once if anything tries to reach it: "Failed" would prove an attempt.
        let mut node = node(dir.path(), "http://ca.example/dir");
        let guild = dir.path().join("house-guild-id");
        fs::remove_file(&guild).unwrap();

        assert_eq!(node.run_once(NOW), Outcome::NoName(NoName::NoGuild));
        assert!(!node.config.state_file.exists(), "no failure was recorded");
        assert!(!node.config.status_file.exists(), "no record for no name");
        assert!(
            !node.config.account_key_file.exists(),
            "no ACME account made"
        );

        // The guild is written while the loop runs: the next pass has a name
        // and works on it (here it fails, because the issuer is fake).
        fs::write(&guild, GUILD).unwrap();
        assert!(matches!(node.run_once(NOW), Outcome::Failed(_)));
        assert_eq!(status(&node), json!([]));

        // With a certificate for that name installed, the record names it.
        let leaf = install_fixture(&node);
        node.run_once(NOW + 3600);
        assert_eq!(status(&node)[0]["fqdn"], NAME);
        assert_eq!(status(&node)[0]["not_after"], leaf.not_after);

        // Moved to another house: the old name's record is taken out, and the
        // certificate for it is not counted as this node's.
        fs::write(&guild, "22".repeat(32)).unwrap();
        node.run_once(NOW + 7200);
        assert_eq!(status(&node), json!([]));

        // The same after a restart, which forgets what it last wrote.
        fs::write(&guild, GUILD).unwrap();
        node.run_once(NOW + 3600);
        assert_eq!(status(&node)[0]["fqdn"], NAME);
        let mut restarted =
            Node::load(&dir.path().join("https.json"), front_desk(dir.path())).unwrap();
        fs::write(&guild, "22".repeat(32)).unwrap();
        restarted.run_once(NOW + 7200);
        assert_eq!(status(&restarted), json!([]));

        // Left every house: nothing is attempted.
        fs::remove_file(&guild).unwrap();
        assert_eq!(node.run_once(NOW), Outcome::NoName(NoName::NoGuild));
    }

    #[test]
    fn node_refuses_a_hand_written_name_that_is_not_its_own() {
        let dir = tempfile::tempdir().unwrap();
        for (stale, part) in [
            // Another key's label (this key's app label).
            ("74m6o7vk72fhhy42.qevsfcwk.mesh.example.net", "key label"),
            // A house this node is not in.
            ("c5vttf3657cgyshy.r54kslfk.mesh.example.net", "mesh label"),
            ("c5vttf3657cgyshy.qevsfcwk.mesh.worldtree.network", "zone"),
        ] {
            let mut node = node_with(dir.path(), "http://ca.example/dir", json!({"fqdn": stale}));
            let Outcome::NameRefused(why) = node.run_once(NOW) else {
                panic!("{stale} was not refused");
            };
            assert!(why.contains(part), "{why}");
            assert!(!node.config.state_file.exists(), "nothing attempted");
        }
        // The node's own name, written out, is accepted (and then attempted).
        let mut node = node_with(dir.path(), "http://ca.example/dir", json!({"fqdn": NAME}));
        assert!(matches!(node.run_once(NOW), Outcome::Failed(_)));
    }

    #[test]
    fn node_owner_key_errors_never_echo_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let mut node = node(dir.path(), &dead_url());
        fs::write(dir.path().join("secret"), "SECRETSECRET").unwrap();
        let outcome = node.run_once(NOW);
        assert!(matches!(outcome, Outcome::NoName(NoName::NodeKey(_))));
        assert!(!format!("{outcome:?}").contains("SECRET"));
    }
}
