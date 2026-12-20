// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 World Tree Network Foundation and the Lightning Mesh contributors
// Lightning Mesh is dual-licensed (AGPL-3.0-or-later or commercial); see LICENSE
// and COMMERCIAL-LICENSE.md at the repository root.

//! The Cloudflare TXT writer against a local stand-in for the Cloudflare v4
//! DNS records API. No token exists for the real zone in this repository and
//! none is needed here: the mock encodes the documented request and response
//! shapes, and the real API has not been exercised.

use std::{
    collections::BTreeSet,
    fs,
    sync::{Arc, Mutex},
    thread,
    time::Duration,
};

use ed25519_dalek::SigningKey;
use mjolnir_acme::cloudflare::{CloudflareError, CloudflareTxtWriter, RECORD_COMMENT};
use mjolnir_mesh::{
    HttpsLabelKind,
    https_dns::{ChallengeTxtRecord, ChallengeTxtWriter, DnsChallengeGate},
    https_issuance::{IssuanceAuthorization, sign_issuance_envelope},
    https_label,
};
use serde_json::{Value, json};
use tiny_http::{Header, Method, Response, Server};

const TOKEN: &str = "cf-test-token-3f9a7c";
const ZONE_ID: &str = "0123456789abcdef0123456789abcdef";
const NAME: &str = "_acme-challenge.host.mesh.example.net";

#[derive(Default)]
struct Zone {
    records: Vec<Value>,
    next_id: u32,
    /// (method, path-and-query, body) of every authorized call.
    calls: Vec<(String, String, Value)>,
    /// Answer creates with "identical record exists".
    identical_on_create: bool,
    /// Ignore the `name` query filter, as a server that changed its API would.
    ignore_name_filter: bool,
}

struct MockCloudflare {
    api: String,
    zone: Arc<Mutex<Zone>>,
    server: Arc<Server>,
}

impl Drop for MockCloudflare {
    fn drop(&mut self) {
        self.server.unblock();
    }
}

impl MockCloudflare {
    fn start() -> Self {
        let server = Arc::new(Server::http("127.0.0.1:0").unwrap());
        let api = format!("http://{}/client/v4", server.server_addr().to_ip().unwrap());
        let zone = Arc::new(Mutex::new(Zone::default()));
        let (thread_server, thread_zone) = (Arc::clone(&server), Arc::clone(&zone));
        thread::spawn(move || {
            while let Ok(mut request) = thread_server.recv() {
                let mut body = String::new();
                request.as_reader().read_to_string(&mut body).unwrap();
                let authorized = request.headers().iter().any(|header| {
                    header.field.equiv("Authorization")
                        && header.value.as_str() == format!("Bearer {TOKEN}")
                });
                let (status, reply) = if authorized {
                    thread_zone.lock().unwrap().handle(
                        request.method(),
                        request.url(),
                        serde_json::from_str(&body).unwrap_or(Value::Null),
                    )
                } else {
                    (
                        403,
                        json!({"success": false, "errors": [
                            {"code": 10000, "message": "Authentication error"}
                        ]}),
                    )
                };
                let response = Response::from_string(reply.to_string())
                    .with_status_code(status)
                    .with_header(Header::from_bytes("Content-Type", "application/json").unwrap());
                let _ = request.respond(response);
            }
        });
        Self { api, zone, server }
    }

    fn writer(&self) -> CloudflareTxtWriter {
        let mut writer = CloudflareTxtWriter::new(ZONE_ID, TOKEN, &self.api, true).unwrap();
        writer.set_propagation_wait(Duration::ZERO);
        writer
    }

    fn seed(&self, name: &str, content: &str, comment: Option<&str>) -> String {
        self.zone.lock().unwrap().insert(name, content, comment)
    }

    fn contents(&self) -> Vec<(String, String)> {
        self.zone
            .lock()
            .unwrap()
            .records
            .iter()
            .map(|r| {
                (
                    r["name"].as_str().unwrap().to_owned(),
                    r["content"].as_str().unwrap().to_owned(),
                )
            })
            .collect()
    }
}

impl Zone {
    fn insert(&mut self, name: &str, content: &str, comment: Option<&str>) -> String {
        self.next_id += 1;
        let id = format!("{:032x}", self.next_id);
        self.records.push(json!({
            "id": id, "type": "TXT", "name": name, "content": content, "comment": comment,
        }));
        id
    }

    fn handle(&mut self, method: &Method, url: &str, body: Value) -> (u16, Value) {
        self.calls
            .push((method.to_string(), url.to_owned(), body.clone()));
        let prefix = format!("/client/v4/zones/{ZONE_ID}/dns_records");
        let rest = url
            .strip_prefix(&prefix)
            .expect("call is scoped to the zone");
        match (method, rest) {
            (Method::Get, query) if query.starts_with('?') => {
                let wanted = query[1..]
                    .split('&')
                    .find_map(|pair| pair.strip_prefix("name="))
                    .expect("list is filtered by name");
                assert!(query.contains("type=TXT"));
                let result: Vec<&Value> = self
                    .records
                    .iter()
                    .filter(|r| self.ignore_name_filter || r["name"] == wanted)
                    .collect();
                (
                    200,
                    json!({"success": true, "errors": [], "result": result}),
                )
            }
            (Method::Post, "") => {
                assert_eq!(body["type"], "TXT", "only TXT records are ever created");
                if self.identical_on_create {
                    return (
                        400,
                        json!({"success": false, "errors": [
                            {"code": 81058, "message": "An identical record already exists."}
                        ]}),
                    );
                }
                let id = self.insert(
                    body["name"].as_str().unwrap(),
                    body["content"].as_str().unwrap(),
                    body["comment"].as_str(),
                );
                (
                    200,
                    json!({"success": true, "errors": [], "result": {"id": id}}),
                )
            }
            (Method::Delete, path) => {
                let id = path.trim_start_matches('/');
                let before = self.records.len();
                self.records.retain(|r| r["id"] != id);
                if self.records.len() == before {
                    return (
                        404,
                        json!({"success": false, "errors": [
                            {"code": 81044, "message": "Record does not exist."}
                        ]}),
                    );
                }
                (
                    200,
                    json!({"success": true, "errors": [], "result": {"id": id}}),
                )
            }
            other => panic!("unexpected Cloudflare call {other:?}"),
        }
    }
}

fn record(value: &str) -> ChallengeTxtRecord {
    ChallengeTxtRecord {
        name: NAME.to_owned(),
        value: value.to_owned(),
    }
}

#[test]
fn cloudflare_creates_a_quoted_marked_txt_waits_then_removes_it() {
    let mock = MockCloudflare::start();
    let mut writer = mock.writer();
    writer.set_propagation_wait(Duration::from_secs(15));
    let waits = Arc::new(Mutex::new(Vec::new()));
    let recorder = Arc::clone(&waits);
    writer.set_sleep(move |wait| recorder.lock().unwrap().push(wait));

    let digest = "A".repeat(43);
    writer.write_txt(&record(&digest)).unwrap();
    let create = mock
        .zone
        .lock()
        .unwrap()
        .calls
        .iter()
        .find(|(method, _, _)| method == "POST")
        .cloned()
        .unwrap();
    assert_eq!(
        create.2,
        json!({
            "type": "TXT",
            "name": NAME,
            "content": format!("\"{digest}\""),
            "ttl": 60,
            "comment": RECORD_COMMENT,
        })
    );
    assert_eq!(*waits.lock().unwrap(), [Duration::from_secs(15)]);
    assert_eq!(mock.contents().len(), 1);

    writer.remove_txt(&record(&digest)).unwrap();
    assert!(mock.contents().is_empty());
    // Removing again finds nothing to do and is not an error.
    writer.remove_txt(&record(&digest)).unwrap();
}

#[test]
fn cloudflare_sweeps_only_its_own_stale_records_at_that_name() {
    let mock = MockCloudflare::start();
    // Left by an interrupted earlier run of this writer.
    mock.seed(NAME, "\"stale-digest\"", Some(RECORD_COMMENT));
    // Someone else's TXT at the same name, and ours at another name.
    mock.seed(NAME, "\"operator-note\"", None);
    mock.seed(
        "_acme-challenge.other.mesh.example.net",
        "\"other-host\"",
        Some(RECORD_COMMENT),
    );
    // An unrelated record a broken name filter would hand back.
    mock.seed("www.example.net", "\"v=spf1 -all\"", Some(RECORD_COMMENT));

    for ignore_name_filter in [false, true] {
        mock.zone.lock().unwrap().ignore_name_filter = ignore_name_filter;
        let mut writer = mock.writer();
        let digest = "B".repeat(43);
        writer.write_txt(&record(&digest)).unwrap();
        let mut contents = mock.contents();
        contents.sort();
        assert_eq!(
            contents,
            [
                (NAME.to_owned(), format!("\"{digest}\"")),
                (NAME.to_owned(), "\"operator-note\"".to_owned()),
                (
                    "_acme-challenge.other.mesh.example.net".to_owned(),
                    "\"other-host\"".to_owned()
                ),
                ("www.example.net".to_owned(), "\"v=spf1 -all\"".to_owned()),
            ],
            "ignore_name_filter={ignore_name_filter}"
        );
        // A fresh writer, as after a restart, still finds and removes it.
        mock.writer().remove_txt(&record(&digest)).unwrap();
        assert_eq!(mock.contents().len(), 3);
    }
}

#[test]
fn cloudflare_reuses_an_identical_record_and_tolerates_the_identical_error() {
    let mock = MockCloudflare::start();
    let digest = "C".repeat(43);
    mock.seed(NAME, &format!("\"{digest}\""), Some(RECORD_COMMENT));
    let mut writer = mock.writer();
    writer.write_txt(&record(&digest)).unwrap();
    assert_eq!(mock.contents().len(), 1, "no duplicate was created");
    assert!(
        !mock
            .zone
            .lock()
            .unwrap()
            .calls
            .iter()
            .any(|(method, _, _)| method == "POST")
    );
    writer.remove_txt(&record(&digest)).unwrap();
    assert!(mock.contents().is_empty());

    mock.zone.lock().unwrap().identical_on_create = true;
    mock.writer().write_txt(&record(&digest)).unwrap();
}

#[test]
fn cloudflare_errors_and_token_handling_never_expose_the_token() {
    let mock = MockCloudflare::start();
    let mut wrong = CloudflareTxtWriter::new(ZONE_ID, "wrong-token-77", &mock.api, true).unwrap();
    let error = wrong.write_txt(&record(&"D".repeat(43))).unwrap_err();
    assert_eq!(
        error,
        CloudflareError::Refused {
            action: "list",
            status: 403,
            detail: "10000 Authentication error".into(),
        }
    );
    assert!(!format!("{error} {error:?}").contains("wrong-token-77"));
    assert!(mock.contents().is_empty());

    // Unreachable API: the error names the cause, never the credential.
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let mut offline =
        CloudflareTxtWriter::new(ZONE_ID, TOKEN, &format!("http://127.0.0.1:{port}/v4"), true)
            .unwrap();
    let error = offline.write_txt(&record(&"D".repeat(43))).unwrap_err();
    assert!(matches!(error, CloudflareError::Unreachable(_)));
    assert!(!format!("{error} {error:?}").contains(TOKEN));

    // The token comes from a file, trimmed; an empty or missing file fails
    // closed, and the error names the path only.
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("cloudflare.token");
    fs::write(&path, format!("{TOKEN}\n")).unwrap();
    assert!(CloudflareTxtWriter::from_token_file(ZONE_ID, &path).is_ok());
    fs::write(&path, "\n").unwrap();
    assert!(matches!(
        CloudflareTxtWriter::from_token_file(ZONE_ID, &path).err(),
        Some(CloudflareError::Token(_))
    ));
    fs::write(&path, "two words").unwrap();
    assert!(CloudflareTxtWriter::from_token_file(ZONE_ID, &path).is_err());
    let missing = dir.path().join("absent.token");
    match CloudflareTxtWriter::from_token_file(ZONE_ID, &missing).err() {
        Some(CloudflareError::Token(detail)) => assert!(detail.ends_with("not found")),
        other => panic!("{other:?}"),
    }

    // Plain HTTP to anything but an explicit loopback mock is refused, as is
    // a zone id that could alter the request path.
    assert!(CloudflareTxtWriter::new(ZONE_ID, TOKEN, "http://api.example/v4", true).is_err());
    assert!(CloudflareTxtWriter::new(ZONE_ID, TOKEN, &mock.api, false).is_err());
    assert!(CloudflareTxtWriter::new("../zones/other", TOKEN, &mock.api, true).is_err());
}

#[test]
fn cloudflare_behind_the_gate_publishes_only_an_owner_authorized_challenge() {
    let mock = MockCloudflare::start();
    let owner = SigningKey::from_bytes(&[9; 32]);
    let now = 1_800_000_000;
    let authorization = IssuanceAuthorization {
        fqdn: format!(
            "{}.qevsfcwk.mesh.example.net",
            https_label(HttpsLabelKind::Node, &owner.verifying_key().to_bytes())
        ),
        txt_digest: "E".repeat(43),
        acme_account: "https://acme.example/acct/1".to_owned(),
        csr_spki_sha256: "42".repeat(32),
        nonce: "0a".repeat(16),
        expires_at: now + 600,
    };
    let envelope = sign_issuance_envelope(&authorization, &owner).unwrap();
    let mut gate = DnsChallengeGate::new("mesh.example.net", mock.writer()).unwrap();

    // A forged envelope reaches the gate and never reaches Cloudflare.
    let forged = envelope.replace("qevsfcwk", "r54kslfk");
    assert_ne!(forged, envelope);
    assert!(
        gate.submit(
            &forged,
            &[0x42; 32],
            now,
            &BTreeSet::new(),
            &BTreeSet::new()
        )
        .is_err()
    );
    assert!(mock.zone.lock().unwrap().calls.is_empty());

    let published = gate
        .submit(
            &envelope,
            &[0x42; 32],
            now,
            &BTreeSet::new(),
            &BTreeSet::new(),
        )
        .unwrap();
    assert_eq!(
        mock.contents(),
        [(
            format!("_acme-challenge.{}", authorization.fqdn),
            format!("\"{}\"", authorization.txt_digest)
        )]
    );
    gate.retract(&published).unwrap();
    assert!(mock.contents().is_empty());
}
