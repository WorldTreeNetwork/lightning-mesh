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
//! The hostname is configuration. Nothing here derives or parses it.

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
/// none itself.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NodeConfig {
    /// The HTTPS name to obtain a certificate for, exactly as it will be served.
    pub fqdn: String,
    /// The DNS zone the issuance gate will publish challenges under.
    pub zone: String,
    /// The issuer's ACME directory URL. There is no built-in default.
    pub directory_url: String,
    /// Lowercase-hex Ed25519 seed of the key that owns `fqdn` (for a router's
    /// own front desk, its node identity key). It signs the issuance
    /// authorization and is never sent anywhere.
    pub owner_key_file: PathBuf,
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
    Failed(String),
}

pub struct Node {
    config: NodeConfig,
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
    pub fn load(path: &Path) -> Result<Self, NodeError> {
        let invalid = |detail: String| NodeError::Config(path.to_owned(), detail);
        let bytes = fs::read(path).map_err(|error| invalid(error.to_string()))?;
        let config: NodeConfig =
            serde_json::from_slice(&bytes).map_err(|error| invalid(error.to_string()))?;
        if config.fqdn.is_empty() || config.zone.is_empty() || config.directory_url.is_empty() {
            return Err(invalid("fqdn, zone and directory_url are required".into()));
        }
        Ok(Self::new(config))
    }

    pub fn new(config: NodeConfig) -> Self {
        Self {
            config,
            renewal_info_checked: None,
            issuer_asked: false,
        }
    }

    pub fn config(&self) -> &NodeConfig {
        &self.config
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
    fn write_status(&self, installed: Option<&CertInfo>, state: &RenewalState) {
        let mut records: Vec<Value> = fs::read(&self.config.status_file)
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default();
        records.retain(|record| record["fqdn"] != self.config.fqdn.as_str());
        if let Some(leaf) = installed {
            records.push(json!({
                "fqdn": self.config.fqdn,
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

    fn owner_key(&self) -> Result<SigningKey, String> {
        // Report the kind of failure only: never echo file contents.
        let text = fs::read_to_string(&self.config.owner_key_file)
            .map_err(|error| format!("owner key file: {}", error.kind()))?;
        let bytes = data_encoding::HEXLOWER
            .decode(text.trim().as_bytes())
            .ok()
            .and_then(|bytes| <[u8; 32]>::try_from(bytes).ok())
            .ok_or("owner key file is not a 32-byte lowercase hex seed")?;
        Ok(SigningKey::from_bytes(&bytes))
    }

    /// One whole order. Returns the installed leaf, or the error text and
    /// any hold the issuer asked for.
    fn issue(
        &self,
        mut directory: HttpsDirectory,
        replacing: Option<&CertInfo>,
        now: u64,
    ) -> Result<CertInfo, (String, Option<u64>)> {
        let fqdn = &self.config.fqdn;
        let plain = |error: String| (error, None);
        let owner = self.owner_key().map_err(plain)?;
        let writer = self.writer().map_err(plain)?;
        let mut gate = DnsChallengeGate::new(self.config.zone.clone(), writer)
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
        let mut state = self.state();
        let installed = install::installed(&self.paths(), &self.config.fqdn);
        self.write_status(installed.as_ref(), &state);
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
                return self.fail(&mut state, installed.as_ref(), now, error.to_string(), hold);
            }
        };
        tracing::info!(fqdn = %self.config.fqdn, ?reason, "requesting HTTPS certificate");
        match self.issue(directory, installed.as_ref(), now) {
            Ok(leaf) => {
                state.record_success(now);
                self.issuer_asked = false;
                self.renewal_info_checked = None;
                self.save_state(&state);
                self.write_status(Some(&leaf), &state);
                tracing::info!(
                    fqdn = %self.config.fqdn,
                    not_after = leaf.not_after,
                    "HTTPS certificate installed"
                );
                Outcome::Issued {
                    reason,
                    not_after: leaf.not_after,
                }
            }
            Err((error, hold)) => self.fail(&mut state, installed.as_ref(), now, error, hold),
        }
    }

    fn fail(
        &self,
        state: &mut RenewalState,
        installed: Option<&CertInfo>,
        now: u64,
        error: String,
        issuer_hold: Option<u64>,
    ) -> Outcome {
        state.record_failure(now, &error, issuer_hold);
        self.save_state(state);
        self.write_status(installed, state);
        tracing::warn!(
            fqdn = %self.config.fqdn,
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
                Outcome::ClockUnset => 60,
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

    const NAME: &str = "host.mesh.example.net";
    // Inside the fixture certificate's validity (2025-01-02 .. 2025-04-02).
    const NOW: u64 = 1_735_790_400 + 86_400;

    fn node(dir: &Path, directory_url: &str) -> Node {
        let config = json!({
            "fqdn": NAME,
            "zone": "mesh.example.net",
            "directory_url": directory_url,
            "owner_key_file": dir.join("owner.key"),
            "dns": {"provider": "challtestsrv", "management_url": "http://127.0.0.1:1"},
            "account_key_file": dir.join("account.p8"),
            "tls_cert": dir.join("hello.crt"),
            "tls_key": dir.join("hello.key"),
            "state_file": dir.join("state.json"),
            "status_file": dir.join("var/run/mjolnir/https-names.json"),
        });
        let path = dir.join("https.json");
        fs::write(&path, config.to_string()).unwrap();
        Node::load(&path).unwrap()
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
            "fqdn": NAME, "zone": "mesh.example.net",
            "owner_key_file": "/x", "directory_url": "https://ca.example/dir",
            "dns": {"provider": "cloudflare", "zone_id": "abc", "token_file": "/t"},
        });
        fs::write(&path, base.to_string()).unwrap();
        let node = Node::load(&path).unwrap();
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
        assert!(Node::load(&path).is_err(), "no built-in issuer default");

        // A secret pasted into the config, instead of a file path, is refused.
        let mut inline_token = base.clone();
        inline_token["dns"]["token"] = json!("secret");
        fs::write(&path, inline_token.to_string()).unwrap();
        assert!(Node::load(&path).is_err());
        assert!(Node::load(&dir.path().join("absent.json")).is_err());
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
    fn node_owner_key_errors_never_echo_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let node = node(dir.path(), &dead_url());
        assert_eq!(
            node.owner_key().err().unwrap(),
            "owner key file: entity not found"
        );
        fs::write(&node.config.owner_key_file, "SECRETSECRET").unwrap();
        let error = node.owner_key().err().unwrap();
        assert!(!error.contains("SECRET"), "{error}");
        fs::write(
            &node.config.owner_key_file,
            format!("{}\n", "ab".repeat(32)),
        )
        .unwrap();
        assert!(node.owner_key().is_ok());
    }
}
