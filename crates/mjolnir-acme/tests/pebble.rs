// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 World Tree Network Foundation and the Lightning Mesh contributors
// Lightning Mesh is dual-licensed (AGPL-3.0-or-later or commercial); see LICENSE
// and COMMERCIAL-LICENSE.md at the repository root.

//! A whole issuance against Pebble, Let's Encrypt's test ACME server: new
//! order to downloaded certificate, then a renewal, with no manual step.
//!
//! Ignored by default because it needs Pebble and its challenge test server
//! running locally. `pebble/run.sh` starts both and runs this test. It never
//! contacts a public certificate authority or a real DNS provider.

use std::{
    collections::BTreeSet,
    env, fs,
    time::{SystemTime, UNIX_EPOCH},
};

use ed25519_dalek::SigningKey;
use mjolnir_acme::{
    cert::{CertInfo, HostKey},
    challtestsrv::ChalltestsrvTxtWriter,
    directory::{DirectoryConfig, HttpsDirectory},
    install::check_chain,
    jws::{AccountKey, ExternalAccountBinding},
};
use mjolnir_mesh::{
    https_acme::{AcmeClient, CourierPayload, DirectoryTransport},
    https_dns::DnsChallengeGate,
    https_label,
};

const ZONE: &str = "mesh.example.net";

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs()
}

fn variable(name: &str) -> String {
    env::var(name).unwrap_or_else(|_| panic!("{name} is not set; run pebble/run.sh"))
}

fn connect(account_pkcs8: &[u8]) -> HttpsDirectory {
    let mut config = DirectoryConfig::new(variable("PEBBLE_DIRECTORY_URL"));
    config.extra_roots_pem = Some(fs::read(variable("PEBBLE_ROOT_PEM")).unwrap());
    if let Ok(key_id) = env::var("PEBBLE_EAB_KID") {
        config.external_account_binding =
            Some(ExternalAccountBinding::new(key_id, &variable("PEBBLE_EAB_KEY")).unwrap());
    }
    HttpsDirectory::connect(config, AccountKey::from_pkcs8(account_pkcs8).unwrap())
        .expect("connect to Pebble")
}

/// One complete order for `fqdn`. Returns the verified leaf and its chain.
fn issue(
    directory: HttpsDirectory,
    owner: &SigningKey,
    fqdn: &str,
    nonce: &str,
) -> (CertInfo, Vec<u8>, HttpsDirectory) {
    let mut client = AcmeClient::new(directory, 30);
    let prepared = client.prepare(fqdn).expect("new order");
    // The TLS key is made here and is never handed to the client or the gate.
    let host_key = HostKey::generate().unwrap();
    let csr = host_key.csr_der(fqdn).unwrap();
    let authorization = prepared
        .authorization(&csr, nonce.to_owned(), now() + 600)
        .unwrap();
    let payload = CourierPayload::sign(&authorization, csr, owner).unwrap();
    let writer = ChalltestsrvTxtWriter::new(&variable("PEBBLE_CHALLTESTSRV_URL")).unwrap();
    let mut gate = DnsChallengeGate::new(ZONE, writer).unwrap();
    let chain = client
        .complete(
            prepared,
            &payload,
            &mut gate,
            now(),
            &BTreeSet::new(),
            &BTreeSet::new(),
        )
        .expect("order completes");
    let leaf = check_chain(&chain, &host_key, fqdn, now())
        .expect("the certificate is for this host key and name, valid now");
    (leaf, chain, client.into_transport())
}

#[test]
#[ignore = "needs a local Pebble; run crates/mjolnir-acme/pebble/run.sh"]
fn pebble_issues_and_renews_with_no_manual_step() {
    let owner = SigningKey::from_bytes(&[0x5a; 32]);
    // The name is plain input to everything under test. It derives from the
    // owner key only because the existing issuance gate requires that.
    let fqdn = format!(
        "a-{}.house.{ZONE}",
        https_label(&owner.verifying_key().to_bytes())
    );
    let (_, account_pkcs8) = AccountKey::generate().unwrap();

    let directory = connect(&account_pkcs8);
    let account_url = directory.account().url.clone();
    println!("pebble: account {account_url}");
    println!("pebble: profiles offered {:?}", directory.profiles());
    assert!(directory.profiles().contains("classic"));

    let (first, chain, mut directory) = issue(directory, &owner, &fqdn, &"01".repeat(16));
    let lifetime = first.not_after - first.not_before;
    println!(
        "pebble: issued {fqdn} serial {} lifetime {} days, chain {} bytes",
        hex(&first.serial),
        lifetime / 86_400,
        chain.len()
    );
    // The harness configures `classic` as a 90-day profile.
    assert!(
        (89 * 86_400..=91 * 86_400).contains(&lifetime),
        "{lifetime}"
    );

    let first_retries = directory.nonce_retries();
    let window = directory.renewal_info(&first).expect("renewal information");
    println!(
        "pebble: renewal window open now: {}",
        window.has_started(now())
    );

    // Renewal: the same account key finds the same account, a new host key
    // gets a new certificate, and the order names the one it replaces.
    let mut directory = connect(&account_pkcs8);
    assert_eq!(
        directory.account().url,
        account_url,
        "account is looked up, not duplicated"
    );
    directory.set_replaces(Some(&first));
    let retried = directory.nonce_retries();
    let (second, _, renewed) = issue(directory, &owner, &fqdn, &"02".repeat(16));
    println!(
        "pebble: badNonce refusals retried: {}",
        first_retries + retried + renewed.nonce_retries()
    );
    assert_ne!(second.serial, first.serial);
    assert_ne!(
        second.spki_der, first.spki_der,
        "renewal rotates the host key"
    );
    println!("pebble: renewed {fqdn} serial {}", hex(&second.serial));
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}
