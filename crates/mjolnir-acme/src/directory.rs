// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 World Tree Network Foundation and the Lightning Mesh contributors
// Lightning Mesh is dual-licensed (AGPL-3.0-or-later or commercial); see LICENSE
// and COMMERCIAL-LICENSE.md at the repository root.

//! RFC 8555 over HTTPS: the network [`DirectoryTransport`].
//!
//! The directory URL is configuration, so any conforming issuer works. What
//! differs between issuers is discovered, not assumed: an order names a
//! profile only where the directory advertises that profile, and an account
//! carries an external binding where the caller supplies one.
//!
//! Every request after the directory and nonce fetch is a JWS signed by the
//! account key. A `badNonce` rejection is retried with the nonce the server
//! just handed back. Polls wait out the server's `Retry-After`.

use std::{
    collections::BTreeSet,
    io::Read,
    sync::Arc,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use mjolnir_mesh::https_acme::{
    AcmeAccount, AcmeAuthorization, AcmeChallenge, AcmeOrder, AuthorizationStatus, ChallengeStatus,
    DirectoryTransport, Identifier, NewOrderRequest, OrderStatus, RenewalInfo,
};
use rustls::pki_types::{CertificateDer, pem::PemObject};
use serde::Deserialize;
use serde_json::{Value, json};
use thiserror::Error;

use crate::{
    cert::CertInfo,
    jws::{AccountKey, ExternalAccountBinding, b64},
};

const BAD_NONCE: &str = "urn:ietf:params:acme:error:badNonce";
const ALREADY_REPLACED: &str = "urn:ietf:params:acme:error:alreadyReplaced";
/// Attempts per signed request when the server keeps refusing nonces.
const NONCE_ATTEMPTS: usize = 6;
/// Directory objects and certificate chains are a few kilobytes.
const MAX_BODY: u64 = 1 << 20;

/// Settings for one issuer. Nothing here is a secret except through the
/// account key and binding passed alongside it.
pub struct DirectoryConfig {
    /// The issuer's ACME directory, for example a Let's Encrypt, ZeroSSL or
    /// Google Trust Services directory URL.
    pub directory_url: String,
    /// Optional `mailto:` contacts for the account.
    pub contacts: Vec<String>,
    pub external_account_binding: Option<ExternalAccountBinding>,
    /// Extra PEM trust anchors for the issuer's own HTTPS endpoint (a private
    /// or test issuer). The public web roots are always trusted.
    pub extra_roots_pem: Option<Vec<u8>>,
    /// Wait between polls when the server names no `Retry-After`.
    pub poll_interval: Duration,
    /// Ceiling on a server-requested poll delay.
    pub max_retry_after: Duration,
    pub timeout: Duration,
    /// Accept `http://` URLs on loopback hosts. For tests against a local
    /// mock only: an issuer on the network is always HTTPS.
    pub allow_loopback_http: bool,
}

impl DirectoryConfig {
    pub fn new(directory_url: impl Into<String>) -> Self {
        Self {
            directory_url: directory_url.into(),
            contacts: Vec::new(),
            external_account_binding: None,
            extra_roots_pem: None,
            poll_interval: Duration::from_secs(2),
            max_retry_after: Duration::from_secs(60),
            timeout: Duration::from_secs(30),
            allow_loopback_http: false,
        }
    }
}

/// An RFC 7807 problem document returned by the issuer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Problem {
    pub status: u16,
    /// The `type` URN, for example `urn:ietf:params:acme:error:rateLimited`.
    pub kind: String,
    pub detail: String,
    /// Seconds the issuer asked the client to stay away.
    pub retry_after: Option<u64>,
}

impl Problem {
    pub fn is_rate_limited(&self) -> bool {
        self.status == 429 || self.kind.ends_with(":rateLimited")
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum DirectoryError {
    /// The issuer could not be reached at all: no route, no name, no TLS.
    #[error("issuer unreachable: {0}")]
    Unreachable(String),
    #[error("issuer refused the request ({}): {} {}", .0.status, .0.kind, .0.detail)]
    Problem(Problem),
    #[error("unexpected issuer response: {0}")]
    Protocol(String),
    #[error("refusing non-HTTPS issuer URL {0}")]
    InsecureUrl(String),
    #[error("issuer does not offer the {0} profile")]
    ProfileUnavailable(String),
    #[error("issuer requires an external account binding and none is configured")]
    ExternalAccountRequired,
    #[error("issuer does not publish renewal information")]
    NoRenewalInfo,
    #[error("issuer trust configuration is invalid: {0}")]
    Trust(String),
    #[error("account key operation failed")]
    Key,
}

impl DirectoryError {
    /// True when nothing reached the issuer: the caller is simply offline.
    pub fn is_unreachable(&self) -> bool {
        matches!(self, Self::Unreachable(_))
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct DirectoryBody {
    new_nonce: String,
    new_account: String,
    new_order: String,
    renewal_info: Option<String>,
    #[serde(default)]
    meta: DirectoryMeta,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct DirectoryMeta {
    #[serde(default)]
    profiles: serde_json::Map<String, Value>,
    #[serde(default)]
    external_account_required: bool,
}

#[derive(Deserialize)]
struct OrderBody {
    status: OrderStatus,
    identifiers: Vec<Identifier>,
    authorizations: Vec<String>,
    finalize: String,
    certificate: Option<String>,
}

#[derive(Deserialize)]
struct AuthorizationBody {
    identifier: Identifier,
    status: AuthorizationStatus,
    #[serde(default)]
    wildcard: bool,
    #[serde(default)]
    challenges: Vec<ChallengeBody>,
}

#[derive(Deserialize)]
struct ChallengeBody {
    #[serde(rename = "type")]
    kind: String,
    url: String,
    #[serde(default)]
    token: String,
    status: ChallengeStatus,
}

struct Reply {
    location: Option<String>,
    retry_after: Option<u64>,
    body: Vec<u8>,
}

enum Signer<'a> {
    /// newAccount: the request carries the public key itself.
    Jwk,
    /// Everything else: the request names the account URL.
    Kid(&'a str),
}

/// A connected, authenticated session with one issuer's directory.
pub struct HttpsDirectory {
    agent: ureq::Agent,
    key: AccountKey,
    account: AcmeAccount,
    new_nonce: String,
    new_order: String,
    renewal_info: Option<String>,
    profiles: BTreeSet<String>,
    nonce: Option<String>,
    poll_interval: Duration,
    max_retry_after: Duration,
    allow_loopback_http: bool,
    /// Earliest instant the next poll may go out.
    next_poll: Option<Instant>,
    replaces: Option<String>,
    last_problem: Option<Problem>,
    nonce_retries: u64,
    sleep: Box<dyn FnMut(Duration) + Send>,
}

impl HttpsDirectory {
    /// Fetch the directory and create or look up the account for `key`.
    /// Creating an account agrees to the issuer's terms of service.
    pub fn connect(config: DirectoryConfig, key: AccountKey) -> Result<Self, DirectoryError> {
        let agent = https_agent(config.extra_roots_pem.as_deref(), config.timeout)?;
        check_url(&config.directory_url, config.allow_loopback_http)?;
        let reply = read(agent.get(&config.directory_url).call())?;
        let directory: DirectoryBody = parse(&reply.body, "directory")?;
        if directory.meta.external_account_required && config.external_account_binding.is_none() {
            return Err(DirectoryError::ExternalAccountRequired);
        }
        let mut this = Self {
            agent,
            account: AcmeAccount {
                url: String::new(),
                key_thumbprint: key.thumbprint(),
            },
            key,
            new_nonce: directory.new_nonce,
            new_order: directory.new_order,
            renewal_info: directory.renewal_info,
            profiles: directory
                .meta
                .profiles
                .into_iter()
                .map(|(k, _)| k)
                .collect(),
            nonce: None,
            poll_interval: config.poll_interval,
            max_retry_after: config.max_retry_after,
            allow_loopback_http: config.allow_loopback_http,
            next_poll: None,
            replaces: None,
            last_problem: None,
            nonce_retries: 0,
            sleep: Box::new(std::thread::sleep),
        };
        let mut payload = json!({"termsOfServiceAgreed": true});
        if !config.contacts.is_empty() {
            payload["contact"] = json!(config.contacts);
        }
        if let Some(binding) = &config.external_account_binding {
            payload["externalAccountBinding"] = binding.bind(&this.key, &directory.new_account);
        }
        let reply = this.post(&directory.new_account, Some(&payload), Signer::Jwk, None)?;
        this.account.url = reply
            .location
            .ok_or_else(|| DirectoryError::Protocol("account response has no Location".into()))?;
        check_url(&this.account.url, this.allow_loopback_http)?;
        Ok(this)
    }

    /// Replace how polls wait. Tests use this to observe pacing without
    /// sleeping.
    pub fn set_sleep(&mut self, sleep: impl FnMut(Duration) + Send + 'static) {
        self.sleep = Box::new(sleep);
    }

    /// Name the certificate the next order renews (RFC 9773 §5). Ignored by
    /// issuers that publish no renewal information.
    pub fn set_replaces(&mut self, certificate: Option<&CertInfo>) {
        self.replaces = certificate.and_then(CertInfo::ari_id);
    }

    /// The last refusal the issuer returned, with its `Retry-After`. The
    /// renewal loop reads this to back off as long as the issuer asked.
    pub fn last_problem(&self) -> Option<&Problem> {
        self.last_problem.as_ref()
    }

    /// How many requests were re-sent after a `badNonce` refusal.
    pub fn nonce_retries(&self) -> u64 {
        self.nonce_retries
    }

    /// Profiles the directory advertises; empty when it has no such notion.
    pub fn profiles(&self) -> &BTreeSet<String> {
        &self.profiles
    }

    /// The issuer's suggested renewal window for an issued certificate
    /// (RFC 9773). This is an unauthenticated GET.
    pub fn renewal_info(&mut self, certificate: &CertInfo) -> Result<RenewalInfo, DirectoryError> {
        let base = self
            .renewal_info
            .clone()
            .ok_or(DirectoryError::NoRenewalInfo)?;
        let id = certificate.ari_id().ok_or(DirectoryError::NoRenewalInfo)?;
        let url = format!("{}/{id}", base.trim_end_matches('/'));
        check_url(&url, self.allow_loopback_http)?;
        let reply = self.remember(read(self.agent.get(&url).call()))?;
        RenewalInfo::parse(&reply.body)
            .map_err(|_| DirectoryError::Protocol("invalid renewal information".into()))
    }

    fn remember(&mut self, result: Result<Reply, DirectoryError>) -> Result<Reply, DirectoryError> {
        if let Err(DirectoryError::Problem(problem)) = &result {
            self.last_problem = Some(problem.clone());
        }
        result
    }

    fn fresh_nonce(&mut self) -> Result<String, DirectoryError> {
        check_url(&self.new_nonce, self.allow_loopback_http)?;
        let response = match self.agent.head(&self.new_nonce).call() {
            Ok(response) | Err(ureq::Error::Status(_, response)) => response,
            Err(ureq::Error::Transport(error)) => return Err(unreachable(&error)),
        };
        response
            .header("Replay-Nonce")
            .map(str::to_owned)
            .ok_or_else(|| DirectoryError::Protocol("newNonce returned no Replay-Nonce".into()))
    }

    /// One signed request. `payload` of `None` is POST-as-GET.
    fn post(
        &mut self,
        url: &str,
        payload: Option<&Value>,
        signer: Signer<'_>,
        accept: Option<&str>,
    ) -> Result<Reply, DirectoryError> {
        check_url(url, self.allow_loopback_http)?;
        let mut attempt = 0;
        loop {
            attempt += 1;
            let nonce = match self.nonce.take() {
                Some(nonce) => nonce,
                None => self.fresh_nonce()?,
            };
            let mut protected = json!({"alg": "ES256", "nonce": nonce, "url": url});
            match signer {
                Signer::Jwk => protected["jwk"] = self.key.jwk(),
                Signer::Kid(kid) => protected["kid"] = json!(kid),
            }
            let body = self
                .key
                .jws(&protected, payload)
                .map_err(|_| DirectoryError::Key)?;
            let mut request = self
                .agent
                .post(url)
                .set("Content-Type", "application/jose+json");
            if let Some(accept) = accept {
                request = request.set("Accept", accept);
            }
            let result = request.send_string(&body);
            // Every response, success or refusal, may carry the next nonce.
            if let Ok(response) | Err(ureq::Error::Status(_, response)) = &result {
                self.nonce = response.header("Replay-Nonce").map(str::to_owned);
            }
            match read(result) {
                Err(DirectoryError::Problem(problem))
                    if problem.kind == BAD_NONCE && attempt < NONCE_ATTEMPTS =>
                {
                    self.nonce_retries += 1;
                    continue;
                }
                other => return self.remember(other),
            }
        }
    }

    fn post_account(
        &mut self,
        url: &str,
        payload: Option<&Value>,
        accept: Option<&str>,
    ) -> Result<Reply, DirectoryError> {
        let kid = self.account.url.clone();
        self.post(url, payload, Signer::Kid(&kid), accept)
    }

    /// Wait out the delay the previous poll was given, then poll.
    fn poll(&mut self, url: &str) -> Result<Reply, DirectoryError> {
        if let Some(due) = self.next_poll.take() {
            let wait = due.saturating_duration_since(Instant::now());
            if !wait.is_zero() {
                (self.sleep)(wait);
            }
        }
        let reply = self.post_account(url, None, None)?;
        let delay = reply
            .retry_after
            .map(Duration::from_secs)
            .unwrap_or(self.poll_interval)
            .min(self.max_retry_after);
        self.next_poll = Some(Instant::now() + delay);
        Ok(reply)
    }

    fn order_from(&self, url: &str, body: &[u8]) -> Result<AcmeOrder, DirectoryError> {
        let order: OrderBody = parse(body, "order")?;
        Ok(AcmeOrder {
            url: url.to_owned(),
            finalize_url: order.finalize,
            authorization_urls: order.authorizations,
            identifiers: order.identifiers,
            status: order.status,
            certificate_url: order.certificate,
        })
    }
}

impl DirectoryTransport for HttpsDirectory {
    type Error = DirectoryError;

    fn account(&self) -> &AcmeAccount {
        &self.account
    }

    fn new_order(&mut self, request: &NewOrderRequest) -> Result<AcmeOrder, Self::Error> {
        let mut payload = json!({"identifiers": request.identifiers});
        // Profiles are an issuer extension. Where the directory lists none,
        // the issuer has one behaviour and naming a profile would be noise.
        if !self.profiles.is_empty() {
            if !self.profiles.contains(&request.profile) {
                return Err(DirectoryError::ProfileUnavailable(request.profile.clone()));
            }
            payload["profile"] = json!(request.profile);
        }
        let new_order = self.new_order.clone();
        let mut reply = None;
        if let Some(replaces) = self
            .replaces
            .clone()
            .filter(|_| self.renewal_info.is_some())
        {
            let mut renewing = payload.clone();
            renewing["replaces"] = json!(replaces);
            match self.post_account(&new_order, Some(&renewing), None) {
                // Someone already renewed that certificate: order plainly.
                Err(DirectoryError::Problem(problem)) if problem.kind == ALREADY_REPLACED => {}
                other => reply = Some(other?),
            }
        }
        let reply = match reply {
            Some(reply) => reply,
            None => self.post_account(&new_order, Some(&payload), None)?,
        };
        let url = reply
            .location
            .ok_or_else(|| DirectoryError::Protocol("order response has no Location".into()))?;
        check_url(&url, self.allow_loopback_http)?;
        self.next_poll = None;
        self.order_from(&url, &reply.body)
    }

    fn authorization(&mut self, url: &str) -> Result<AcmeAuthorization, Self::Error> {
        let reply = self.poll(url)?;
        let body: AuthorizationBody = parse(&reply.body, "authorization")?;
        Ok(AcmeAuthorization {
            identifier: body.identifier,
            wildcard: body.wildcard,
            status: body.status,
            challenges: body
                .challenges
                .into_iter()
                .map(|challenge| AcmeChallenge {
                    kind: challenge.kind,
                    url: challenge.url,
                    token: challenge.token,
                    status: challenge.status,
                })
                .collect(),
        })
    }

    fn challenge_ready(&mut self, url: &str) -> Result<(), Self::Error> {
        self.post_account(url, Some(&json!({})), None)?;
        Ok(())
    }

    fn order(&mut self, url: &str) -> Result<AcmeOrder, Self::Error> {
        let reply = self.poll(url)?;
        self.order_from(url, &reply.body)
    }

    fn finalize(&mut self, url: &str, csr_der: &[u8]) -> Result<(), Self::Error> {
        let reply = self.post_account(url, Some(&json!({"csr": b64(csr_der)})), None)?;
        // The finalize response is the order; respect its pacing too.
        if let Some(seconds) = reply.retry_after {
            self.next_poll =
                Some(Instant::now() + Duration::from_secs(seconds).min(self.max_retry_after));
        }
        Ok(())
    }

    fn certificate(&mut self, url: &str) -> Result<Vec<u8>, Self::Error> {
        Ok(self
            .post_account(url, None, Some("application/pem-certificate-chain"))?
            .body)
    }
}

/// The one HTTPS client configuration this crate uses: rustls with the ring
/// provider named explicitly, the public web roots, plus any extra anchors.
pub(crate) fn https_agent(
    extra_roots_pem: Option<&[u8]>,
    timeout: Duration,
) -> Result<ureq::Agent, DirectoryError> {
    let mut roots = rustls::RootCertStore::empty();
    roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    if let Some(pem) = extra_roots_pem {
        let mut added = 0;
        for certificate in CertificateDer::pem_slice_iter(pem) {
            let certificate =
                certificate.map_err(|_| DirectoryError::Trust("unreadable PEM root".into()))?;
            roots
                .add(certificate)
                .map_err(|_| DirectoryError::Trust("root is not a usable trust anchor".into()))?;
            added += 1;
        }
        if added == 0 {
            return Err(DirectoryError::Trust("no PEM root in extra roots".into()));
        }
    }
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let tls = rustls::ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|error| DirectoryError::Trust(error.to_string()))?
        .with_root_certificates(roots)
        .with_no_client_auth();
    Ok(ureq::AgentBuilder::new()
        .tls_config(Arc::new(tls))
        .timeout(timeout)
        .redirects(0)
        .user_agent(concat!("mjolnir-acme/", env!("CARGO_PKG_VERSION")))
        .build())
}

/// Issuer URLs are HTTPS. Loopback HTTP is accepted only for a local mock.
pub(crate) fn check_url(url: &str, allow_loopback_http: bool) -> Result<(), DirectoryError> {
    let well_formed = url.bytes().all(|b| b.is_ascii_graphic());
    if well_formed
        && url
            .strip_prefix("https://")
            .is_some_and(|rest| !rest.is_empty())
    {
        return Ok(());
    }
    if well_formed
        && allow_loopback_http
        && let Some(rest) = url.strip_prefix("http://")
    {
        let authority = rest.split('/').next().unwrap_or("");
        let host = authority
            .rsplit_once(':')
            .map_or(authority, |(host, _)| host);
        if matches!(host, "127.0.0.1" | "localhost" | "[::1]") {
            return Ok(());
        }
    }
    Err(DirectoryError::InsecureUrl(url.chars().take(120).collect()))
}

fn unreachable(error: &ureq::Transport) -> DirectoryError {
    // The transport error names the URL and the cause; neither is secret.
    DirectoryError::Unreachable(error.to_string())
}

fn parse<T: for<'de> Deserialize<'de>>(body: &[u8], what: &str) -> Result<T, DirectoryError> {
    serde_json::from_slice(body)
        .map_err(|error| DirectoryError::Protocol(format!("malformed {what}: {error}")))
}

/// Turn an HTTP exchange into a reply or a problem. Bodies are bounded.
fn read(result: Result<ureq::Response, ureq::Error>) -> Result<Reply, DirectoryError> {
    let (status, response) = match result {
        Ok(response) => (response.status(), response),
        Err(ureq::Error::Status(status, response)) => (status, response),
        Err(ureq::Error::Transport(error)) => return Err(unreachable(&error)),
    };
    let location = response.header("Location").map(str::to_owned);
    let retry_after = response.header("Retry-After").and_then(retry_after_seconds);
    let mut body = Vec::new();
    response
        .into_reader()
        .take(MAX_BODY)
        .read_to_end(&mut body)
        .map_err(|error| DirectoryError::Unreachable(error.to_string()))?;
    if !(200..300).contains(&status) {
        let document: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
        let text = |key: &str| {
            document[key]
                .as_str()
                .unwrap_or("")
                .chars()
                .take(300)
                .collect()
        };
        return Err(DirectoryError::Problem(Problem {
            status,
            kind: text("type"),
            detail: text("detail"),
            retry_after,
        }));
    }
    Ok(Reply {
        location,
        retry_after,
        body,
    })
}

/// `Retry-After` as seconds from now: delta-seconds or an IMF-fixdate.
pub(crate) fn retry_after_seconds(value: &str) -> Option<u64> {
    let value = value.trim();
    if let Ok(seconds) = value.parse::<u64>() {
        return Some(seconds);
    }
    let now = SystemTime::now().duration_since(UNIX_EPOCH).ok()?.as_secs();
    Some(http_date(value)?.saturating_sub(now))
}

/// `Sun, 06 Nov 1994 08:49:37 GMT` to Unix seconds.
fn http_date(value: &str) -> Option<u64> {
    let mut parts = value.split_ascii_whitespace();
    parts.next()?; // Day name.
    let day: u64 = parts.next()?.parse().ok()?;
    let month_name = parts.next()?;
    let month = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ]
    .iter()
    .position(|name| *name == month_name)? as u64
        + 1;
    let year: u64 = parts.next()?.parse().ok()?;
    let mut clock = parts
        .next()?
        .split(':')
        .map(|field| field.parse::<u64>().ok());
    let (hour, minute, second) = (clock.next()??, clock.next()??, clock.next()??);
    if parts.next() != Some("GMT") || year < 1970 || day == 0 || day > 31 || hour > 23 {
        return None;
    }
    let y = year - u64::from(month <= 2);
    let era = y / 400;
    let yoe = y - era * 400;
    let m = if month > 2 { month - 3 } else { month + 9 };
    let doy = (153 * m + 2) / 5 + day - 1;
    let days = (era * 146_097 + yoe * 365 + yoe / 4 - yoe / 100 + doy).checked_sub(719_468)?;
    Some(days * 86_400 + hour * 3600 + minute * 60 + second)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn directory_urls_must_be_https_except_explicit_loopback() {
        assert!(check_url("https://acme.example/dir", false).is_ok());
        for url in [
            "http://acme.example/dir",
            "http://127.0.0.1:1/dir",
            "ftp://acme.example",
            "https://",
            "",
            "https://acme.example/a b",
        ] {
            assert!(
                matches!(check_url(url, false), Err(DirectoryError::InsecureUrl(_))),
                "{url}"
            );
        }
        for url in [
            "http://127.0.0.1:14000/dir",
            "http://localhost/dir",
            "http://[::1]:8/x",
        ] {
            assert!(check_url(url, true).is_ok(), "{url}");
        }
        // Loopback allowance is by exact host, not by prefix.
        for url in ["http://127.0.0.1.evil.example/dir", "http://acme.example/"] {
            assert!(check_url(url, true).is_err(), "{url}");
        }
    }

    #[test]
    fn directory_retry_after_reads_seconds_and_http_dates() {
        assert_eq!(retry_after_seconds("7"), Some(7));
        assert_eq!(retry_after_seconds(" 120 "), Some(120));
        // RFC 9110 example; epoch independently known as 784111777.
        assert_eq!(
            http_date("Sun, 06 Nov 1994 08:49:37 GMT"),
            Some(784_111_777)
        );
        assert_eq!(http_date("Thu, 01 Jan 1970 00:00:00 GMT"), Some(0));
        // A date in the past means "now".
        assert_eq!(
            retry_after_seconds("Sun, 06 Nov 1994 08:49:37 GMT"),
            Some(0)
        );
        for bad in ["", "soon", "Sun, 06 Nov 1994 08:49:37 PST", "06 Nov 1994"] {
            assert_eq!(retry_after_seconds(bad), None, "{bad}");
        }
    }
}
