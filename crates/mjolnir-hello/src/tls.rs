//! Optional HTTPS origin. HTTP remains available even without TLS material.
//!
//! The listener is supervised: it starts when a certificate and key appear,
//! and restarts on the same address when they are replaced, so a first
//! certificate or a renewal takes effect without restarting the process.

use std::{
    error::Error,
    fs, io,
    sync::mpsc::{self, RecvTimeoutError},
    time::{Duration, SystemTime},
};

use tiny_http::{Request, Response, Server, SslConfig};

use crate::config::Config;

type TlsError = Box<dyn Error + Send + Sync>;

pub struct Origin {
    name: String,
    port: u16,
}

impl Origin {
    fn new(name: &str, port: u16) -> Result<Self, TlsError> {
        let name = name.to_ascii_lowercase();
        let labels: Vec<_> = name.split('.').collect();
        if name.len() > 253
            || labels.len() < 3
            || !mjolnir_mesh::is_https_key_label(labels[0])
            || labels.iter().any(|label| {
                label.is_empty()
                    || label.len() > 63
                    || label.starts_with('-')
                    || label.ends_with('-')
                    || !label
                        .bytes()
                        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
            })
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "--tls-name must be one <16-character key label>.<mesh-label>.<zone> DNS origin",
            )
            .into());
        }
        Ok(Self { name, port })
    }

    fn allows(&self, headers: &[tiny_http::Header]) -> bool {
        let mut hosts = headers.iter().filter(|h| h.field.equiv("Host"));
        let Some(host) = hosts.next() else {
            return false;
        };
        hosts.next().is_none()
            && (host.value.as_str().eq_ignore_ascii_case(&self.name)
                || host
                    .value
                    .as_str()
                    .eq_ignore_ascii_case(&format!("{}:{}", self.name, self.port)))
    }

    pub fn check_request(&self, request: Request) -> Option<Request> {
        if self.allows(request.headers()) {
            return Some(request);
        }
        if let Err(err) =
            request.respond(Response::from_string("Misdirected Request\n").with_status_code(421))
        {
            tracing::warn!(%err, "failed to reject foreign TLS Host");
        }
        None
    }
}

/// Missing flags or either missing PEM file leave TLS off, without binding.
pub fn start(config: &Config) -> Result<Option<(Server, Origin)>, TlsError> {
    let (Some(cert), Some(key)) = (&config.tls_cert, &config.tls_key) else {
        return Ok(None);
    };
    if !cert.is_file() || !key.is_file() {
        return Ok(None);
    }
    let name = config
        .tls_name
        .as_deref()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "TLS requires --tls-name"))?;
    let mut origin = Origin::new(name, 443)?;
    let bind = match &config.tls_bind {
        Some(bind) => bind.clone(),
        None => {
            let (host, _) = config.bind.rsplit_once(':').ok_or_else(|| {
                io::Error::new(io::ErrorKind::InvalidInput, "--bind must include a port")
            })?;
            format!("{host}:443")
        }
    };
    let server = Server::https(
        &bind,
        SslConfig {
            certificate: fs::read(cert)?,
            private_key: fs::read(key)?,
        },
    )?;
    origin.port = server
        .server_addr()
        .to_ip()
        .expect("TCP TLS listener")
        .port();
    tracing::info!(%bind, name = %origin.name, "mjolnir-hello TLS listening");
    Ok(Some((server, origin)))
}

/// What is on disk right now: size and modification time of both files, or
/// `None` while either is missing. An atomic replace always changes it.
fn stamp(config: &Config) -> Option<[(u64, SystemTime); 2]> {
    let one = |path: &std::path::Path| {
        let metadata = fs::metadata(path).ok()?;
        Some((metadata.len(), metadata.modified().ok()?))
    };
    Some([
        one(config.tls_cert.as_deref()?)?,
        one(config.tls_key.as_deref()?)?,
    ])
}

/// Keep the TLS listener matched to the material on disk, forever. `serve`
/// handles requests until the server is unblocked. Returns at once when TLS
/// is not configured. The plain-HTTP listener is never touched.
pub fn supervise(config: &Config, poll: Duration, serve: impl Fn(&Server, &Origin) + Sync) {
    if config.tls_cert.is_none() || config.tls_key.is_none() {
        return;
    }
    let mut reported = false;
    loop {
        let loaded = stamp(config);
        match start(config) {
            Ok(Some((server, origin))) => {
                reported = false;
                let (done, finished) = mpsc::channel::<()>();
                std::thread::scope(|scope| {
                    let server = &server;
                    scope.spawn(move || {
                        // Wake every `poll`; stop as soon as serving ends.
                        while finished.recv_timeout(poll) == Err(RecvTimeoutError::Timeout) {
                            if stamp(config) != loaded {
                                tracing::info!("TLS certificate changed on disk; reloading");
                                server.unblock();
                                return;
                            }
                        }
                    });
                    serve(server, &origin);
                    drop(done);
                });
                // Dropping the server closes the listener; the next turn
                // binds again with whatever is on disk now.
            }
            Ok(None) => std::thread::sleep(poll),
            Err(err) => {
                // A half-replaced pair or a port not yet released: say so
                // once, then keep trying quietly.
                if !reported {
                    tracing::warn!(%err, "TLS listener not started; will retry");
                    reported = true;
                }
                std::thread::sleep(poll.min(Duration::from_secs(1)));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;
    use tiny_http::Header;

    const NAME: &str = "abcdefghijklmnop.qevsfcwk.mesh.worldtree.network";

    #[test]
    fn tls_origin_optional_flags_and_default_paths() {
        let config = Config::parse_from(["hello"]);
        assert_eq!(config.bind, "127.0.0.1:8080");
        assert!(start(&config).unwrap().is_none());
        let config = Config::parse_from(["hello", "--tls-cert", "--tls-key"]);
        assert_eq!(
            config.tls_cert.unwrap().to_str(),
            Some("/etc/mjolnir/hello.crt")
        );
        assert_eq!(
            config.tls_key.unwrap().to_str(),
            Some("/etc/mjolnir/hello.key")
        );
    }

    #[test]
    fn tls_origin_missing_files_leave_tls_off() {
        let dir = tempfile::tempdir().unwrap();
        let cert = dir.path().join("hello.crt");
        let key = dir.path().join("hello.key");
        let config = Config::parse_from([
            "hello",
            "--tls-cert",
            cert.to_str().unwrap(),
            "--tls-key",
            key.to_str().unwrap(),
            "--tls-name",
            NAME,
            "--tls-bind",
            "invalid-bind",
        ]);
        assert!(start(&config).unwrap().is_none());
        fs::write(&cert, "not a certificate").unwrap();
        assert!(start(&config).unwrap().is_none());
        fs::remove_file(&cert).unwrap();
        fs::write(&key, "not a key").unwrap();
        assert!(start(&config).unwrap().is_none());
        let mut config = config;
        config.tls_key = None;
        assert!(start(&config).unwrap().is_none());
    }

    #[test]
    fn tls_origin_rejects_foreign_missing_duplicate_and_wrong_port_hosts() {
        let origin = Origin::new(NAME, 443).unwrap();
        let host = |name: &str| Header::from_bytes("Host", name).unwrap();
        assert!(origin.allows(&[host(NAME)]));
        assert!(origin.allows(&[host(&format!("{NAME}:443"))]));
        assert!(origin.allows(&[host(&NAME.to_ascii_uppercase())]));
        for foreign in [
            "hello.mesh",
            "bcdefghijklmnopq.qevsfcwk.mesh.worldtree.network",
            "abcdefghijklmnop.r54kslfk.mesh.worldtree.network",
            "evil.example",
            "",
            &format!("{NAME}.evil.example"),
            &format!("{NAME}:80"),
        ] {
            assert!(!origin.allows(&[host(foreign)]), "{foreign}");
        }
        assert!(!origin.allows(&[]));
        assert!(!origin.allows(&[host(NAME), host(NAME)]));
        let foreign = tiny_http::TestRequest::new()
            .with_https()
            .with_header(host("foreign.example"));
        assert!(origin.check_request(foreign.into()).is_none());
        let own = tiny_http::TestRequest::new()
            .with_https()
            .with_header(host(NAME));
        assert!(origin.check_request(own.into()).is_some());
    }

    #[test]
    fn tls_origin_requires_a_key_label_name() {
        for name in [
            "hello.mesh",
            "*.qevsfcwk.mesh.worldtree.network",
            "qevsfcwk.mesh.worldtree.network",
            "n-abcdefghijklmnop.qevsfcwk.mesh.worldtree.network",
            "a-abcdefghijklmnop.qevsfcwk.mesh.worldtree.network",
            "short.home.example",
            "0123456789abcdef.home.example",
            "abcdefghijklmnop.example",
        ] {
            assert!(Origin::new(name, 443).is_err(), "{name}");
        }
    }

    #[test]
    fn tls_origin_init_guards_files_and_keeps_both_paths() {
        let script = include_str!("../../../deploy/openwrt/files/etc/init.d/mjolnir-hello");
        assert!(script.contains("'/etc/mjolnir/hello.crt'"));
        assert!(script.contains("'/etc/mjolnir/hello.key'"));
        assert!(script.contains("[ -f \"$tls_cert\" ] && [ -f \"$tls_key\" ]"));
        assert!(
            script.contains(
                "--tls-cert \"$tls_cert\" --tls-key \"$tls_key\" --tls-name \"$tls_name\""
            )
        );
        assert!(script.contains("for keep_path in \"$tls_cert\" \"$tls_key\""));
        // Issuance is opt-in, and its account key and state survive sysupgrade.
        assert!(script.contains("config_get https_config   hello https_config    ''"));
        assert!(script.contains("${https_config:+/etc/mjolnir/https/}"));
        assert!(script.contains("--https-config \"$https_config\""));
        assert!(script.contains("grep -qxF \"$keep_path\" /etc/sysupgrade.conf"));
        assert!(script.contains(">> /etc/sysupgrade.conf"));
        assert!(script.contains("procd_append_param command --bind \"$bind\""));
    }

    /// A TLS client that accepts anything and reports the leaf it was shown.
    fn presented_leaf(port: u16) -> Vec<u8> {
        use rustls::client::danger::{
            HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier,
        };
        use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
        use std::sync::Arc;

        #[derive(Debug)]
        struct AcceptAny(Vec<rustls::SignatureScheme>);
        impl ServerCertVerifier for AcceptAny {
            fn verify_server_cert(
                &self,
                _: &CertificateDer<'_>,
                _: &[CertificateDer<'_>],
                _: &ServerName<'_>,
                _: &[u8],
                _: UnixTime,
            ) -> Result<ServerCertVerified, rustls::Error> {
                Ok(ServerCertVerified::assertion())
            }
            fn verify_tls12_signature(
                &self,
                _: &[u8],
                _: &CertificateDer<'_>,
                _: &rustls::DigitallySignedStruct,
            ) -> Result<HandshakeSignatureValid, rustls::Error> {
                Ok(HandshakeSignatureValid::assertion())
            }
            fn verify_tls13_signature(
                &self,
                _: &[u8],
                _: &CertificateDer<'_>,
                _: &rustls::DigitallySignedStruct,
            ) -> Result<HandshakeSignatureValid, rustls::Error> {
                Ok(HandshakeSignatureValid::assertion())
            }
            fn supported_verify_schemes(&self) -> Vec<rustls::SignatureScheme> {
                self.0.clone()
            }
        }

        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let schemes = provider
            .signature_verification_algorithms
            .supported_schemes();
        let client = rustls::ClientConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .unwrap()
            .dangerous()
            .with_custom_certificate_verifier(Arc::new(AcceptAny(schemes)))
            .with_no_client_auth();
        let mut connection =
            rustls::ClientConnection::new(Arc::new(client), ServerName::try_from(NAME).unwrap())
                .unwrap();
        let mut socket = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
        while connection.is_handshaking() {
            connection.complete_io(&mut socket).unwrap();
        }
        connection.peer_certificates().unwrap()[0].to_vec()
    }

    #[test]
    fn tls_supervisor_starts_on_first_certificate_and_reloads_on_renewal() {
        use mjolnir_acme::{
            cert::{HostKey, fixtures::self_signed_pem, pem_certificates},
            install::{TlsPaths, install},
        };
        use std::sync::{Arc, Mutex};

        let dir = tempfile::tempdir().unwrap();
        let paths = TlsPaths {
            cert: dir.path().join("hello.crt"),
            key: dir.path().join("hello.key"),
        };
        // The supervisor never returns; give it a config that outlives the test.
        let config: &'static Config = Box::leak(Box::new(Config::parse_from([
            "hello",
            "--tls-cert",
            paths.cert.to_str().unwrap(),
            "--tls-key",
            paths.key.to_str().unwrap(),
            "--tls-name",
            NAME,
            "--tls-bind",
            "127.0.0.1:0",
        ])));
        let ports = Arc::new(Mutex::new(Vec::new()));
        let seen = Arc::clone(&ports);
        std::thread::spawn(move || {
            supervise(config, Duration::from_millis(40), |server, origin| {
                seen.lock().unwrap().push(origin.port);
                for request in server.incoming_requests() {
                    if let Some(request) = origin.check_request(request) {
                        let _ = request.respond(Response::from_string("ok"));
                    }
                }
            })
        });
        let listener = |count: usize| -> u16 {
            for _ in 0..200 {
                if let Some(port) = ports.lock().unwrap().get(count - 1) {
                    return *port;
                }
                std::thread::sleep(Duration::from_millis(25));
            }
            panic!("TLS listener {count} never started");
        };
        // An installer that writes the key the way issuance does, so this
        // also proves the listener accepts that key encoding.
        let now = 1_735_790_400 + 86_400;
        let put = |key: &HostKey| -> Vec<u8> {
            let chain = self_signed_pem(key, NAME, "250102040000Z", "20250402040000Z");
            install(&paths, chain.as_bytes(), key, NAME, now).unwrap();
            pem_certificates(chain.as_bytes()).unwrap().remove(0)
        };

        // No certificate yet: no listener, and no error either.
        std::thread::sleep(Duration::from_millis(150));
        assert!(ports.lock().unwrap().is_empty());

        // First certificate: the listener comes up by itself.
        let first = put(&HostKey::generate().unwrap());
        assert!(presented_leaf(listener(1)) == first);

        // Renewal: a new key and chain replace the old; the listener follows.
        let second = put(&HostKey::generate().unwrap());
        assert!(second != first);
        assert!(presented_leaf(listener(2)) == second);
    }

    /// The whole path on one machine against Pebble: no certificate, issue,
    /// install, and this listener serving a chain that a strict TLS client
    /// accepts for the name. Run by crates/mjolnir-acme/pebble/run.sh.
    #[test]
    #[ignore = "needs a local Pebble; run crates/mjolnir-acme/pebble/run.sh"]
    fn tls_pebble_issued_certificate_is_served_and_verifies() {
        use mjolnir_acme::node::{Node, Outcome, unix_now};
        use rustls::pki_types::{CertificateDer, ServerName, pem::PemObject};
        use std::sync::{Arc, Mutex};

        let variable = |name: &str| std::env::var(name).unwrap_or_else(|_| panic!("{name} unset"));
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let owner = ed25519_dalek::SigningKey::from_bytes(&[0x3c; 32]);
        let name = format!(
            "{}.qevsfcwk.mesh.example.net",
            mjolnir_mesh::https_label(
                mjolnir_mesh::HttpsLabelKind::Node,
                &owner.verifying_key().to_bytes()
            )
        );
        fs::write(
            root.join("node.secret"),
            data_encoding::HEXLOWER.encode(&owner.to_bytes()),
        )
        .unwrap();
        let (cert, key) = (root.join("hello.crt"), root.join("hello.key"));
        let mut settings = serde_json::json!({
            "fqdn": name,
            "zone": "mesh.example.net",
            "directory_url": variable("PEBBLE_DIRECTORY_URL"),
            "owner_key_file": root.join("node.secret"),
            "dns": {"provider": "challtestsrv",
                    "management_url": variable("PEBBLE_CHALLTESTSRV_URL")},
            "extra_roots_file": variable("PEBBLE_ROOT_PEM"),
            "account_key_file": root.join("acme-account.p8"),
            "tls_cert": cert, "tls_key": key,
            "state_file": root.join("state.json"),
            "status_file": root.join("var/run/mjolnir/https-names.json"),
        });
        if let Ok(key_id) = std::env::var("PEBBLE_EAB_KID") {
            fs::write(root.join("eab.key"), variable("PEBBLE_EAB_KEY")).unwrap();
            settings["external_account_binding"] =
                serde_json::json!({"key_id": key_id, "hmac_key_file": root.join("eab.key")});
        }
        fs::write(root.join("https.json"), settings.to_string()).unwrap();

        let config: &'static Config = Box::leak(Box::new(Config::parse_from([
            "hello",
            "--tls-cert",
            cert.to_str().unwrap(),
            "--tls-key",
            key.to_str().unwrap(),
            "--tls-name",
            &name,
            "--tls-bind",
            "127.0.0.1:0",
        ])));
        let ports = Arc::new(Mutex::new(Vec::new()));
        let seen = Arc::clone(&ports);
        std::thread::spawn(move || {
            supervise(config, Duration::from_millis(40), |server, origin| {
                seen.lock().unwrap().push(origin.port);
                for request in server.incoming_requests() {
                    if let Some(request) = origin.check_request(request) {
                        let _ = request.respond(Response::from_string("front desk"));
                    }
                }
            })
        });

        // The listener is already supervising an empty directory when the
        // certificate arrives, as on a node getting its first one.
        let outcome = Node::load(&root.join("https.json"))
            .unwrap()
            .run_once(unix_now());
        assert!(matches!(outcome, Outcome::Issued { .. }), "{outcome:?}");
        let port = (0..200)
            .find_map(|_| {
                std::thread::sleep(Duration::from_millis(25));
                ports.lock().unwrap().first().copied()
            })
            .expect("TLS listener started after the certificate was installed");

        // A strict client: chain to the issuer's root, name and validity.
        let mut roots = rustls::RootCertStore::empty();
        for anchor in CertificateDer::pem_file_iter(variable("PEBBLE_ISSUER_ROOT_PEM")).unwrap() {
            roots.add(anchor.unwrap()).unwrap();
        }
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let client = rustls::ClientConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_root_certificates(roots)
            .with_no_client_auth();
        let mut connection = rustls::ClientConnection::new(
            Arc::new(client),
            ServerName::try_from(name.clone()).unwrap(),
        )
        .unwrap();
        let mut socket = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
        let mut stream = rustls::Stream::new(&mut connection, &mut socket);
        use std::io::{Read, Write};
        write!(
            stream,
            "GET / HTTP/1.1\r\nHost: {name}\r\nConnection: close\r\n\r\n"
        )
        .unwrap();
        let mut reply = Vec::new();
        let _ = stream.read_to_end(&mut reply);
        let reply = String::from_utf8_lossy(&reply);
        assert!(reply.starts_with("HTTP/1.1 200"), "{reply}");
        assert!(reply.ends_with("front desk"), "{reply}");
        println!("pebble hello: {name} served over verified TLS on port {port}");

        // A wrong name is refused by the client before any request.
        let mut roots = rustls::RootCertStore::empty();
        for anchor in CertificateDer::pem_file_iter(variable("PEBBLE_ISSUER_ROOT_PEM")).unwrap() {
            roots.add(anchor.unwrap()).unwrap();
        }
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let client = rustls::ClientConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_root_certificates(roots)
            .with_no_client_auth();
        let mut wrong = rustls::ClientConnection::new(
            Arc::new(client),
            ServerName::try_from("aaaaaaaaaaaaaaaa.qevsfcwk.mesh.example.net").unwrap(),
        )
        .unwrap();
        let mut socket = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
        let mut failed = false;
        while wrong.is_handshaking() {
            if wrong.complete_io(&mut socket).is_err() {
                failed = true;
                break;
            }
        }
        assert!(failed, "a certificate for another name must not verify");
    }
}
