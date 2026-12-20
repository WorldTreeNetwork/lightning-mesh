// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 World Tree Network Foundation and the Lightning Mesh contributors
// Lightning Mesh is dual-licensed (AGPL-3.0-or-later or commercial); see LICENSE
// and COMMERCIAL-LICENSE.md at the repository root.

//! DNS-01 TXT records in a Cloudflare-hosted zone.
//!
//! This is one provider behind [`ChallengeTxtWriter`]. A bring-your-own zone
//! on another host implements the same trait and nothing else changes.
//!
//! The writer holds an API token scoped to DNS edits on one zone, read from a
//! file. It is given the zone id rather than looking it up, so the token
//! needs no permission to list zones. The token is never formatted: this type
//! has no `Debug`, and errors carry Cloudflare's code and message only.
//!
//! It sits behind the issuance gate, which decides what may be published.
//! The writer's own safety net is narrow: it creates and deletes only TXT
//! records, and only deletes records it marked as its own.

use std::{collections::BTreeMap, fs, io, io::Read, path::Path, time::Duration};

use mjolnir_mesh::https_dns::{ChallengeTxtRecord, ChallengeTxtWriter};
use serde_json::{Value, json};
use thiserror::Error;

use crate::directory::{check_url, https_agent};

pub const CLOUDFLARE_API: &str = "https://api.cloudflare.com/client/v4";
/// Marks records this writer made, so cleanup never touches anyone else's.
pub const RECORD_COMMENT: &str = "mjolnir acme dns-01";
/// Cloudflare's minimum explicit TTL.
const TTL_SECONDS: u64 = 60;
const IDENTICAL_RECORD_EXISTS: i64 = 81058;
const MAX_BODY: u64 = 1 << 20;

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum CloudflareError {
    #[error("Cloudflare API token file: {0}")]
    Token(String),
    #[error("Cloudflare configuration: {0}")]
    Config(String),
    #[error("Cloudflare unreachable: {0}")]
    Unreachable(String),
    #[error("Cloudflare refused {action} (HTTP {status}): {detail}")]
    Refused {
        action: &'static str,
        status: u16,
        detail: String,
    },
    #[error("unexpected Cloudflare response to {0}")]
    Protocol(&'static str),
}

pub struct CloudflareTxtWriter {
    agent: ureq::Agent,
    api: String,
    zone_id: String,
    authorization: String,
    /// How long to let a new record reach the zone's name servers before the
    /// CA is told to look.
    propagation_wait: Duration,
    sleep: Box<dyn FnMut(Duration) + Send>,
    /// Ids of records created here, by (name, value).
    created: BTreeMap<(String, String), String>,
}

impl CloudflareTxtWriter {
    /// `token_file` holds the API token and nothing else. Give the token
    /// only "Zone / DNS / Edit" on the one zone named by `zone_id`.
    pub fn from_token_file(zone_id: &str, token_file: &Path) -> Result<Self, CloudflareError> {
        // The path is configuration, not a secret; the contents are.
        let token = fs::read_to_string(token_file).map_err(|error| {
            CloudflareError::Token(format!("{}: {}", token_file.display(), describe(&error)))
        })?;
        Self::new(zone_id, token.trim(), CLOUDFLARE_API, false)
    }

    /// `allow_loopback_http` exists for tests against a local mock.
    pub fn new(
        zone_id: &str,
        token: &str,
        api: &str,
        allow_loopback_http: bool,
    ) -> Result<Self, CloudflareError> {
        if token.is_empty() || !token.bytes().all(|b| b.is_ascii_graphic()) {
            return Err(CloudflareError::Token(
                "empty or not a single printable token".into(),
            ));
        }
        if zone_id.is_empty() || !zone_id.bytes().all(|b| b.is_ascii_alphanumeric()) {
            return Err(CloudflareError::Config(
                "zone id must be alphanumeric".into(),
            ));
        }
        check_url(api, allow_loopback_http)
            .map_err(|error| CloudflareError::Config(error.to_string()))?;
        Ok(Self {
            agent: https_agent(None, Duration::from_secs(30))
                .map_err(|error| CloudflareError::Config(error.to_string()))?,
            api: api.trim_end_matches('/').to_owned(),
            zone_id: zone_id.to_owned(),
            authorization: format!("Bearer {token}"),
            propagation_wait: Duration::from_secs(15),
            sleep: Box::new(std::thread::sleep),
            created: BTreeMap::new(),
        })
    }

    pub fn set_propagation_wait(&mut self, wait: Duration) {
        self.propagation_wait = wait;
    }

    /// Replace how the propagation wait is spent. For tests.
    pub fn set_sleep(&mut self, sleep: impl FnMut(Duration) + Send + 'static) {
        self.sleep = Box::new(sleep);
    }

    fn records_url(&self) -> String {
        format!("{}/zones/{}/dns_records", self.api, self.zone_id)
    }

    fn call(
        &self,
        action: &'static str,
        request: ureq::Request,
        body: Option<&Value>,
    ) -> Result<Value, CloudflareError> {
        let request = request.set("Authorization", &self.authorization);
        let result = match body {
            Some(body) => request
                .set("Content-Type", "application/json")
                .send_string(&body.to_string()),
            None => request.call(),
        };
        let (status, response) = match result {
            Ok(response) => (response.status(), response),
            Err(ureq::Error::Status(status, response)) => (status, response),
            Err(ureq::Error::Transport(error)) => {
                // Names the URL and cause. Headers, where the token lives,
                // are never part of a ureq error.
                return Err(CloudflareError::Unreachable(error.to_string()));
            }
        };
        let mut bytes = Vec::new();
        response
            .into_reader()
            .take(MAX_BODY)
            .read_to_end(&mut bytes)
            .map_err(|error| CloudflareError::Unreachable(error.to_string()))?;
        let document: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
        if (200..300).contains(&status) && document["success"] == true {
            return Ok(document);
        }
        let detail = document["errors"]
            .as_array()
            .map(|errors| {
                errors
                    .iter()
                    .map(|error| {
                        format!(
                            "{} {}",
                            error["code"],
                            error["message"].as_str().unwrap_or("")
                        )
                    })
                    .collect::<Vec<_>>()
                    .join("; ")
            })
            .unwrap_or_default();
        Err(CloudflareError::Refused {
            action,
            status,
            detail: detail.chars().take(300).collect(),
        })
    }

    /// TXT records at exactly `name`: `(id, value, ours)`.
    fn list(&self, name: &str) -> Result<Vec<(String, String, bool)>, CloudflareError> {
        let request = self
            .agent
            .get(&self.records_url())
            .query("type", "TXT")
            .query("name", name)
            .query("per_page", "100");
        let document = self.call("list", request, None)?;
        let records = document["result"]
            .as_array()
            .ok_or(CloudflareError::Protocol("list"))?;
        // Filter again here: correctness must not rest on the server having
        // applied the name filter.
        Ok(records
            .iter()
            .filter(|record| {
                record["type"] == "TXT"
                    && record["name"]
                        .as_str()
                        .is_some_and(|found| found.eq_ignore_ascii_case(name))
            })
            .filter_map(|record| {
                Some((
                    record["id"].as_str()?.to_owned(),
                    record["content"].as_str()?.trim_matches('"').to_owned(),
                    record["comment"] == RECORD_COMMENT,
                ))
            })
            .collect())
    }

    fn delete(&self, id: &str) -> Result<(), CloudflareError> {
        if id.is_empty() || !id.bytes().all(|b| b.is_ascii_alphanumeric()) {
            return Err(CloudflareError::Protocol("record id"));
        }
        let request = self.agent.delete(&format!("{}/{id}", self.records_url()));
        match self.call("delete", request, None) {
            // Already gone is the outcome we wanted.
            Ok(_) | Err(CloudflareError::Refused { status: 404, .. }) => Ok(()),
            Err(error) => Err(error),
        }
    }
}

fn describe(error: &io::Error) -> &'static str {
    match error.kind() {
        io::ErrorKind::NotFound => "not found",
        io::ErrorKind::PermissionDenied => "permission denied",
        _ => "unreadable",
    }
}

impl ChallengeTxtWriter for CloudflareTxtWriter {
    type Error = CloudflareError;

    fn write_txt(&mut self, record: &ChallengeTxtRecord) -> Result<(), Self::Error> {
        let key = (record.name.clone(), record.value.clone());
        // Clear what earlier, interrupted runs left at this name. Only
        // records carrying this writer's comment are ever removed.
        let mut present = None;
        for (id, value, ours) in self.list(&record.name)? {
            if value == record.value {
                present = Some(id);
            } else if ours {
                self.delete(&id)?;
            }
        }
        let id = match present {
            Some(id) => id,
            None => {
                let body = json!({
                    "type": "TXT",
                    "name": record.name,
                    // TXT content is a quoted character-string (RFC 1035).
                    "content": format!("\"{}\"", record.value),
                    "ttl": TTL_SECONDS,
                    "comment": RECORD_COMMENT,
                });
                let request = self.agent.post(&self.records_url());
                match self.call("create", request, Some(&body)) {
                    Ok(document) => document["result"]["id"]
                        .as_str()
                        .ok_or(CloudflareError::Protocol("create"))?
                        .to_owned(),
                    Err(CloudflareError::Refused { detail, .. })
                        if detail.starts_with(&IDENTICAL_RECORD_EXISTS.to_string()) =>
                    {
                        // Raced with ourselves: the record is there, which is
                        // all the CA needs. Its id is found again on removal.
                        String::new()
                    }
                    Err(error) => return Err(error),
                }
            }
        };
        if !id.is_empty() {
            self.created.insert(key, id);
        }
        if !self.propagation_wait.is_zero() {
            (self.sleep)(self.propagation_wait);
        }
        Ok(())
    }

    fn remove_txt(&mut self, record: &ChallengeTxtRecord) -> Result<(), Self::Error> {
        let key = (record.name.clone(), record.value.clone());
        if let Some(id) = self.created.remove(&key) {
            return self.delete(&id);
        }
        for (id, value, _) in self.list(&record.name)? {
            if value == record.value {
                self.delete(&id)?;
            }
        }
        Ok(())
    }
}
