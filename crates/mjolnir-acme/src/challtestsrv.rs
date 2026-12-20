// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 World Tree Network Foundation and the Lightning Mesh contributors
// Lightning Mesh is dual-licensed (AGPL-3.0-or-later or commercial); see LICENSE
// and COMMERCIAL-LICENSE.md at the repository root.

//! A [`ChallengeTxtWriter`] for `pebble-challtestsrv`, the DNS server Let's
//! Encrypt ships for testing ACME clients. It exists so a whole issuance can
//! be proven against a local Pebble. It only ever talks to loopback: it is a
//! test fixture, not a DNS provider.

use std::time::Duration;

use mjolnir_mesh::https_dns::{ChallengeTxtRecord, ChallengeTxtWriter};
use serde_json::json;

use crate::directory::{DirectoryError, check_url};

pub struct ChalltestsrvTxtWriter {
    agent: ureq::Agent,
    management_url: String,
}

impl ChalltestsrvTxtWriter {
    /// `management_url` is the test server's management interface, for
    /// example `http://127.0.0.1:8055`. Anything but loopback is refused.
    pub fn new(management_url: &str) -> Result<Self, DirectoryError> {
        if !management_url.starts_with("http://") {
            return Err(DirectoryError::InsecureUrl(management_url.to_owned()));
        }
        check_url(management_url, true)?;
        Ok(Self {
            agent: ureq::AgentBuilder::new()
                .timeout(Duration::from_secs(10))
                .redirects(0)
                .build(),
            management_url: management_url.trim_end_matches('/').to_owned(),
        })
    }

    fn call(&self, action: &str, body: serde_json::Value) -> Result<(), String> {
        self.agent
            .post(&format!("{}/{action}", self.management_url))
            .set("Content-Type", "application/json")
            .send_string(&body.to_string())
            .map(|_| ())
            .map_err(|error| format!("challtestsrv {action} failed: {error}"))
    }
}

impl ChallengeTxtWriter for ChalltestsrvTxtWriter {
    type Error = String;

    fn write_txt(&mut self, record: &ChallengeTxtRecord) -> Result<(), Self::Error> {
        self.call(
            "set-txt",
            json!({"host": format!("{}.", record.name), "value": record.value}),
        )
    }

    fn remove_txt(&mut self, record: &ChallengeTxtRecord) -> Result<(), Self::Error> {
        self.call("clear-txt", json!({"host": format!("{}.", record.name)}))
    }
}
