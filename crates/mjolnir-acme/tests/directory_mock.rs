// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 World Tree Network Foundation and the Lightning Mesh contributors
// Lightning Mesh is dual-licensed (AGPL-3.0-or-later or commercial); see LICENSE
// and COMMERCIAL-LICENSE.md at the repository root.

//! The network transport against an in-process issuer that checks what a real
//! one checks: every JWS signature, every nonce exactly once, the `url` and
//! `kid` headers. Deterministic and offline; the Pebble harness
//! (`pebble/run.sh`) covers a real ACME server.

use std::{
    collections::BTreeSet,
    sync::{Arc, Mutex},
    thread,
    time::Duration,
};

use data_encoding::BASE64URL_NOPAD;
use ed25519_dalek::SigningKey;
use mjolnir_acme::{
    cert::{HostKey, parse_certificate},
    directory::{DirectoryConfig, DirectoryError, HttpsDirectory},
    jws::{AccountKey, ExternalAccountBinding},
};
use mjolnir_mesh::{
    HttpsLabelKind,
    https_acme::{AcmeClient, AcmeError, CourierPayload},
    https_dns::{DnsChallengeGate, InMemoryTxtWriter},
    https_label,
};
use ring::{
    hmac,
    signature::{ECDSA_P256_SHA256_FIXED, UnparsedPublicKey},
};
use serde_json::{Value, json};
use tiny_http::{Header, Method, Response, Server};

const NOW: u64 = 1_800_000_000;
const CHAIN: &str = "-----BEGIN CERTIFICATE-----\nbW9jaw==\n-----END CERTIFICATE-----\n";

#[derive(Default)]
struct Behaviour {
    /// Reject this many signed requests with badNonce before accepting.
    bad_nonces: usize,
    profiles: Option<Vec<&'static str>>,
    external_account_required: bool,
    renewal_info: bool,
    /// Answer newOrder carrying `replaces` with alreadyReplaced.
    already_replaced: bool,
    rate_limit_orders: bool,
}

#[derive(Default)]
struct State {
    behaviour: Behaviour,
    issued_nonces: BTreeSet<String>,
    nonce_counter: u64,
    account_jwk: Option<Value>,
    /// (path, payload) of every accepted signed request, in order.
    accepted: Vec<(String, Value)>,
    rejected_nonces: usize,
    authorization_polls: usize,
    order_polls: usize,
    finalized: bool,
    challenge_ready: bool,
    fqdn: String,
}

struct MockCa {
    base: String,
    state: Arc<Mutex<State>>,
    server: Arc<Server>,
}

impl Drop for MockCa {
    fn drop(&mut self) {
        self.server.unblock();
    }
}

fn unb64(text: &str) -> Vec<u8> {
    BASE64URL_NOPAD.decode(text.as_bytes()).expect("base64url")
}

fn header(name: &str, value: &str) -> Header {
    Header::from_bytes(name, value).unwrap()
}

impl MockCa {
    fn start(behaviour: Behaviour, fqdn: &str) -> Self {
        let server = Arc::new(Server::http("127.0.0.1:0").unwrap());
        let base = format!("http://{}", server.server_addr().to_ip().unwrap());
        let state = Arc::new(Mutex::new(State {
            behaviour,
            fqdn: fqdn.to_owned(),
            ..State::default()
        }));
        let (thread_server, thread_state, thread_base) =
            (Arc::clone(&server), Arc::clone(&state), base.clone());
        thread::spawn(move || {
            while let Ok(mut request) = thread_server.recv() {
                let mut body = String::new();
                request.as_reader().read_to_string(&mut body).unwrap();
                let path = request.url().to_owned();
                let (status, headers, body) = thread_state.lock().unwrap().handle(
                    &thread_base,
                    request.method(),
                    &path,
                    &body,
                );
                let mut response = Response::from_string(body).with_status_code(status);
                for (name, value) in headers {
                    response.add_header(header(name, &value));
                }
                let _ = request.respond(response);
            }
        });
        Self {
            base,
            state,
            server,
        }
    }

    fn config(&self) -> DirectoryConfig {
        let mut config = DirectoryConfig::new(format!("{}/dir", self.base));
        config.allow_loopback_http = true;
        config
    }

    fn accepted(&self) -> Vec<(String, Value)> {
        self.state.lock().unwrap().accepted.clone()
    }
}

type Reply = (u16, Vec<(&'static str, String)>, String);

impl State {
    fn nonce(&mut self) -> String {
        self.nonce_counter += 1;
        let nonce = format!("nonce-{}", self.nonce_counter);
        self.issued_nonces.insert(nonce.clone());
        nonce
    }

    fn problem(&mut self, status: u16, kind: &str) -> Reply {
        let nonce = self.nonce();
        (
            status,
            vec![("Replay-Nonce", nonce)],
            json!({"type": format!("urn:ietf:params:acme:error:{kind}"), "detail": kind})
                .to_string(),
        )
    }

    fn order_body(&self, base: &str) -> Value {
        let status = match (self.finalized, self.challenge_ready, self.order_polls) {
            (true, _, polls) if polls >= 4 => "valid",
            (true, _, _) => "processing",
            (false, true, polls) if polls >= 2 => "ready",
            _ => "pending",
        };
        let mut body = json!({
            "status": status,
            "identifiers": [{"type": "dns", "value": self.fqdn}],
            "authorizations": [format!("{base}/authz/1")],
            "finalize": format!("{base}/finalize/1"),
        });
        if status == "valid" {
            body["certificate"] = json!(format!("{base}/cert/1"));
        }
        body
    }

    fn handle(&mut self, base: &str, method: &Method, path: &str, body: &str) -> Reply {
        match (method, path) {
            (Method::Get, "/dir") => {
                let mut meta = json!({});
                if let Some(profiles) = &self.behaviour.profiles {
                    meta["profiles"] = profiles
                        .iter()
                        .map(|p| (p.to_string(), json!("x")))
                        .collect();
                }
                if self.behaviour.external_account_required {
                    meta["externalAccountRequired"] = json!(true);
                }
                let mut directory = json!({
                    "newNonce": format!("{base}/nonce"),
                    "newAccount": format!("{base}/acct"),
                    "newOrder": format!("{base}/order"),
                    "meta": meta,
                });
                if self.behaviour.renewal_info {
                    directory["renewalInfo"] = json!(format!("{base}/ari"));
                }
                return (200, vec![], directory.to_string());
            }
            (Method::Head, "/nonce") => {
                let nonce = self.nonce();
                return (200, vec![("Replay-Nonce", nonce)], String::new());
            }
            (Method::Get, path) if path.starts_with("/ari/") => {
                return (
                    200,
                    vec![("Retry-After", "21600".into())],
                    json!({"suggestedWindow": {
                        "start": "2025-01-02T04:00:00Z", "end": "2025-01-03T04:00:00Z"
                    }})
                    .to_string(),
                );
            }
            (Method::Post, _) => {}
            _ => return (405, vec![], String::new()),
        }

        // Every POST is a flattened JWS. Check it as an issuer would.
        let jws: Value = serde_json::from_str(body).expect("JWS body");
        let protected_b64 = jws["protected"].as_str().unwrap();
        let payload_b64 = jws["payload"].as_str().unwrap();
        let protected: Value = serde_json::from_slice(&unb64(protected_b64)).unwrap();
        assert_eq!(protected["alg"], "ES256");
        assert_eq!(
            protected["url"],
            format!("{base}{path}"),
            "url header binds the request"
        );
        let nonce = protected["nonce"].as_str().unwrap();
        assert!(
            self.issued_nonces.remove(nonce),
            "nonce {nonce} was never issued or was reused"
        );
        if self.behaviour.bad_nonces > 0 {
            self.behaviour.bad_nonces -= 1;
            self.rejected_nonces += 1;
            return self.problem(400, "badNonce");
        }
        let jwk = if path == "/acct" {
            assert!(
                protected.get("kid").is_none(),
                "newAccount uses jwk, not kid"
            );
            protected["jwk"].clone()
        } else {
            assert!(protected.get("jwk").is_none());
            assert_eq!(protected["kid"], format!("{base}/acct/1"));
            self.account_jwk.clone().expect("account exists")
        };
        let mut point = vec![4];
        point.extend(unb64(jwk["x"].as_str().unwrap()));
        point.extend(unb64(jwk["y"].as_str().unwrap()));
        UnparsedPublicKey::new(&ECDSA_P256_SHA256_FIXED, point)
            .verify(
                format!("{protected_b64}.{payload_b64}").as_bytes(),
                &unb64(jws["signature"].as_str().unwrap()),
            )
            .expect("JWS signature verifies against the account key");
        let payload: Value = if payload_b64.is_empty() {
            Value::Null // POST-as-GET.
        } else {
            serde_json::from_slice(&unb64(payload_b64)).unwrap()
        };

        let mut headers = vec![];
        let (status, reply) = match path {
            "/acct" => {
                if self.behaviour.external_account_required {
                    let binding = &payload["externalAccountBinding"];
                    let signed = format!(
                        "{}.{}",
                        binding["protected"].as_str().unwrap(),
                        binding["payload"].as_str().unwrap()
                    );
                    hmac::verify(
                        &hmac::Key::new(hmac::HMAC_SHA256, b"issuer-mac-key"),
                        signed.as_bytes(),
                        &unb64(binding["signature"].as_str().unwrap()),
                    )
                    .expect("external account binding MAC verifies");
                }
                self.account_jwk = Some(jwk);
                headers.push(("Location", format!("{base}/acct/1")));
                (201, json!({"status": "valid"}).to_string())
            }
            "/order" => {
                if self.behaviour.rate_limit_orders {
                    let mut reply = self.problem(429, "rateLimited");
                    reply.1.push(("Retry-After", "3600".into()));
                    return reply;
                }
                if self.behaviour.already_replaced && payload.get("replaces").is_some() {
                    self.accepted.push((path.to_owned(), payload));
                    return self.problem(409, "alreadyReplaced");
                }
                headers.push(("Location", format!("{base}/order/1")));
                (201, self.order_body(base).to_string())
            }
            "/authz/1" => {
                self.authorization_polls += 1;
                // Pending on the poll right after "ready", valid on the next.
                let valid = self.challenge_ready && self.authorization_polls >= 3;
                if !valid {
                    headers.push(("Retry-After", "7".into()));
                }
                let status = if valid { "valid" } else { "pending" };
                (
                    200,
                    json!({
                        "identifier": {"type": "dns", "value": self.fqdn},
                        "status": status,
                        "challenges": [
                            {"type": "http-01", "url": format!("{base}/chall/0"),
                             "token": "h".repeat(32), "status": "pending"},
                            {"type": "dns-01", "url": format!("{base}/chall/1"),
                             "token": "d".repeat(32), "status": status},
                        ],
                    })
                    .to_string(),
                )
            }
            "/chall/1" => {
                assert_eq!(payload, json!({}));
                self.challenge_ready = true;
                (200, json!({"status": "processing"}).to_string())
            }
            "/order/1" => {
                self.order_polls += 1;
                (200, self.order_body(base).to_string())
            }
            "/finalize/1" => {
                self.finalized = true;
                headers.push(("Retry-After", "5".into()));
                (200, self.order_body(base).to_string())
            }
            "/cert/1" => (200, CHAIN.to_owned()),
            other => panic!("unexpected POST {other}"),
        };
        self.accepted.push((path.to_owned(), payload));
        let nonce = self.nonce();
        headers.push(("Replay-Nonce", nonce));
        (status, headers, reply)
    }
}

fn owner() -> SigningKey {
    SigningKey::from_bytes(&[7; 32])
}

fn fqdn() -> String {
    // The name is an input to the transport. The issuance gate, unchanged
    // here, still requires it to derive from the signing owner key.
    format!(
        "{}.qevsfcwk.mesh.example.net",
        https_label(HttpsLabelKind::App, &owner().verifying_key().to_bytes())
    )
}

fn account_key() -> AccountKey {
    AccountKey::generate().unwrap().0
}

#[test]
fn directory_full_order_with_bad_nonces_pacing_and_profile() {
    let ca = MockCa::start(
        Behaviour {
            bad_nonces: 3,
            profiles: Some(vec!["classic", "shortlived"]),
            ..Behaviour::default()
        },
        &fqdn(),
    );
    let mut directory = HttpsDirectory::connect(ca.config(), account_key()).unwrap();
    let sleeps = Arc::new(Mutex::new(Vec::new()));
    let recorder = Arc::clone(&sleeps);
    directory.set_sleep(move |wait| recorder.lock().unwrap().push(wait));
    assert_eq!(directory.profiles().len(), 2);

    let mut client = AcmeClient::new(directory, 8);
    let prepared = client.prepare(&fqdn()).unwrap();
    let host_key = HostKey::generate().unwrap();
    let csr = host_key.csr_der(&fqdn()).unwrap();
    let authorization = prepared
        .authorization(&csr, "01".repeat(16), NOW + 600)
        .unwrap();
    let payload = CourierPayload::sign(&authorization, csr.clone(), &owner()).unwrap();
    let mut gate = DnsChallengeGate::new("example.net", InMemoryTxtWriter::default()).unwrap();
    let chain = client
        .complete(
            prepared,
            &payload,
            &mut gate,
            NOW,
            &BTreeSet::new(),
            &BTreeSet::new(),
        )
        .unwrap();
    assert_eq!(chain, CHAIN.as_bytes());

    let state = ca.state.lock().unwrap();
    assert_eq!(
        state.rejected_nonces, 3,
        "three badNonce refusals were retried"
    );
    drop(state);
    let accepted = ca.accepted();
    let paths: Vec<&str> = accepted.iter().map(|(path, _)| path.as_str()).collect();
    assert_eq!(paths[..4], ["/acct", "/order", "/authz/1", "/chall/1"]);
    assert_eq!(paths.last(), Some(&"/cert/1"));
    assert_eq!(accepted[0].1["termsOfServiceAgreed"], true);
    assert_eq!(
        accepted[1].1,
        json!({"identifiers": [{"type": "dns", "value": fqdn()}], "profile": "classic"})
    );
    let finalize = &accepted.iter().find(|(p, _)| p == "/finalize/1").unwrap().1;
    assert_eq!(unb64(finalize["csr"].as_str().unwrap()), csr);
    for (path, payload) in &accepted {
        if matches!(path.as_str(), "/authz/1" | "/order/1" | "/cert/1") {
            assert!(payload.is_null(), "{path} is POST-as-GET");
        }
    }
    // The one TXT the gate published is the digest for this account's key.
    assert_eq!(gate.writer().records().len(), 1);
    assert_eq!(gate.writer().records()[0].value, authorization.txt_digest);

    // Pending authorizations asked for 7 s; the finalize response for 5 s.
    let sleeps = sleeps.lock().unwrap();
    let near = |wait: &Duration, seconds: u64| {
        *wait <= Duration::from_secs(seconds) && *wait > Duration::from_secs(seconds - 1)
    };
    assert!(
        sleeps.iter().filter(|w| near(w, 7)).count() >= 2,
        "{sleeps:?}"
    );
    assert!(sleeps.iter().any(|w| near(w, 5)), "{sleeps:?}");
    assert!(sleeps.iter().all(|w| *w <= Duration::from_secs(7)));
}

#[test]
fn directory_omits_profile_where_none_advertised_and_refuses_an_unoffered_one() {
    let ca = MockCa::start(Behaviour::default(), &fqdn());
    let mut client = AcmeClient::new(
        HttpsDirectory::connect(ca.config(), account_key()).unwrap(),
        2,
    );
    client.prepare(&fqdn()).unwrap();
    assert_eq!(
        ca.accepted()[1].1,
        json!({"identifiers": [{"type": "dns", "value": fqdn()}]})
    );

    let ca = MockCa::start(
        Behaviour {
            profiles: Some(vec!["shortlived"]),
            ..Behaviour::default()
        },
        &fqdn(),
    );
    let mut client = AcmeClient::new(
        HttpsDirectory::connect(ca.config(), account_key()).unwrap(),
        2,
    );
    assert_eq!(
        client.prepare(&fqdn()).err(),
        Some(AcmeError::Transport(
            "issuer does not offer the classic profile".into()
        ))
    );
    assert_eq!(ca.accepted().len(), 1, "no order was placed");
}

#[test]
fn directory_external_account_binding_is_required_then_verified() {
    let behaviour = || Behaviour {
        external_account_required: true,
        ..Behaviour::default()
    };
    let ca = MockCa::start(behaviour(), &fqdn());
    assert_eq!(
        HttpsDirectory::connect(ca.config(), account_key()).err(),
        Some(DirectoryError::ExternalAccountRequired)
    );
    assert!(
        ca.accepted().is_empty(),
        "no account request without a binding"
    );

    let mut config = ca.config();
    config.external_account_binding = Some(
        ExternalAccountBinding::new("kid-7", &BASE64URL_NOPAD.encode(b"issuer-mac-key")).unwrap(),
    );
    config.contacts = vec!["mailto:ops@example.net".into()];
    HttpsDirectory::connect(config, account_key()).unwrap();
    let account = &ca.accepted()[0].1;
    assert_eq!(account["contact"], json!(["mailto:ops@example.net"]));
    let protected: Value = serde_json::from_slice(&unb64(
        account["externalAccountBinding"]["protected"]
            .as_str()
            .unwrap(),
    ))
    .unwrap();
    assert_eq!(protected["kid"], "kid-7");
    assert_eq!(protected["url"], format!("{}/acct", ca.base));
}

#[test]
fn directory_renewal_names_the_replaced_certificate_and_recovers_when_already_replaced() {
    // Any certificate with an authority key id will do as the predecessor.
    let predecessor = parse_certificate(&fixture_certificate()).unwrap();
    let id = predecessor.ari_id().unwrap();
    for already_replaced in [false, true] {
        let ca = MockCa::start(
            Behaviour {
                renewal_info: true,
                already_replaced,
                ..Behaviour::default()
            },
            &fqdn(),
        );
        let mut directory = HttpsDirectory::connect(ca.config(), account_key()).unwrap();
        let window = directory.renewal_info(&predecessor).unwrap();
        assert!(window.contains(1_735_790_400) && !window.contains(1_735_876_800));
        directory.set_replaces(Some(&predecessor));
        let mut client = AcmeClient::new(directory, 2);
        client.prepare(&fqdn()).unwrap();
        let orders: Vec<Value> = ca
            .accepted()
            .into_iter()
            .filter(|(path, _)| path == "/order")
            .map(|(_, payload)| payload)
            .collect();
        assert_eq!(orders[0]["replaces"], id.as_str());
        assert_eq!(orders.len(), if already_replaced { 2 } else { 1 });
        assert!(orders.last().unwrap().get("replaces").is_none() == already_replaced);
    }

    // An issuer without renewal information is never sent `replaces`.
    let ca = MockCa::start(Behaviour::default(), &fqdn());
    let mut directory = HttpsDirectory::connect(ca.config(), account_key()).unwrap();
    assert_eq!(
        directory.renewal_info(&predecessor).err(),
        Some(DirectoryError::NoRenewalInfo)
    );
    directory.set_replaces(Some(&predecessor));
    AcmeClient::new(directory, 2).prepare(&fqdn()).unwrap();
    assert!(ca.accepted()[1].1.get("replaces").is_none());
}

#[test]
fn directory_surfaces_rate_limits_with_retry_after_and_gives_up_on_endless_bad_nonces() {
    let ca = MockCa::start(
        Behaviour {
            rate_limit_orders: true,
            ..Behaviour::default()
        },
        &fqdn(),
    );
    let mut client = AcmeClient::new(
        HttpsDirectory::connect(ca.config(), account_key()).unwrap(),
        2,
    );
    assert!(matches!(
        client.prepare(&fqdn()),
        Err(AcmeError::Transport(_))
    ));
    let problem = client.transport().last_problem().unwrap();
    assert!(problem.is_rate_limited());
    assert_eq!(problem.retry_after, Some(3600));

    let ca = MockCa::start(
        Behaviour {
            bad_nonces: usize::MAX,
            ..Behaviour::default()
        },
        &fqdn(),
    );
    match HttpsDirectory::connect(ca.config(), account_key()).err() {
        Some(DirectoryError::Problem(problem)) => {
            assert!(problem.kind.ends_with(":badNonce"));
        }
        other => panic!("expected a badNonce problem, got {other:?}"),
    }
    assert_eq!(
        ca.state.lock().unwrap().rejected_nonces,
        6,
        "bounded retries"
    );
}

#[test]
fn directory_offline_is_unreachable_and_plain_http_is_refused() {
    // A listener that is bound and immediately dropped: nothing answers.
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let mut config = DirectoryConfig::new(format!("http://127.0.0.1:{port}/dir"));
    config.allow_loopback_http = true;
    config.timeout = Duration::from_secs(2);
    let error = HttpsDirectory::connect(config, account_key())
        .err()
        .unwrap();
    assert!(error.is_unreachable(), "{error}");

    let config = DirectoryConfig::new(format!("http://127.0.0.1:{port}/dir"));
    assert!(matches!(
        HttpsDirectory::connect(config, account_key()).err(),
        Some(DirectoryError::InsecureUrl(_))
    ));
}

/// A minimal certificate carrying a serial and an authority key identifier.
fn fixture_certificate() -> Vec<u8> {
    fn tlv(tag: u8, value: &[u8]) -> Vec<u8> {
        assert!(value.len() < 128);
        [&[tag, value.len() as u8][..], value].concat()
    }
    let algorithm = tlv(
        0x30,
        &tlv(0x06, &[0x2a, 0x86, 0x48, 0xce, 0x3d, 0x04, 0x03, 0x02]),
    );
    let aki = tlv(
        0x30,
        &[
            tlv(0x06, &[0x55, 0x1d, 0x23]),
            tlv(0x04, &tlv(0x30, &tlv(0x80, &[1, 2, 3, 4]))),
        ]
        .concat(),
    );
    let tbs = tlv(
        0x30,
        &[
            tlv(0xa0, &tlv(0x02, &[2])),
            tlv(0x02, &[0x42]),
            algorithm.clone(),
            tlv(0x30, &[]),
            tlv(
                0x30,
                &[tlv(0x17, b"250102040000Z"), tlv(0x17, b"250402040000Z")].concat(),
            ),
            tlv(0x30, &[]),
            tlv(0x30, &[]),
            tlv(0xa3, &tlv(0x30, &aki)),
        ]
        .concat(),
    );
    tlv(0x30, &[tbs, algorithm, tlv(0x03, &[0, 1])].concat())
}
