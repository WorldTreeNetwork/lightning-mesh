//! Optional HTTPS origin. HTTP remains available even without TLS material.
//!
//! The listener is supervised: it starts when the node has a name (node key
//! and guild, see `FrontDesk`) and a certificate for it, and restarts on the
//! same address when either changes, so a first certificate, a renewal or a
//! guild assignment takes effect without restarting the process.

use std::{
    error::Error,
    fs, io,
    sync::mpsc::{self, RecvTimeoutError},
    time::Duration,
};

use mjolnir_mesh::https_front_desk::{FrontDesk, check_front_desk_name};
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
                "the TLS name must be one <16-character key label>.<mesh-label>.<zone> DNS origin",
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

/// What the TLS listener would serve right now, read in one go so that what
/// is compared and what is served are the same bytes.
#[derive(Debug, PartialEq, Eq)]
enum Material {
    /// Nothing to serve: no TLS flags, no name (no guild, no node key), no
    /// certificate, or a certificate for a name this node no longer has.
    Off,
    /// The key and chain on disk are not a pair: an install caught between
    /// its two renames. Whatever is serving keeps serving.
    Unsettled,
    Ready {
        name: String,
        cert: Vec<u8>,
        key: Vec<u8>,
    },
}

/// Read the name and the pair. A `--tls-name` that is not the derived name is
/// an error, so TLS stays off rather than serving a name the node does not
/// own.
fn material(config: &Config, desk: &FrontDesk) -> Result<Material, TlsError> {
    let (Some(cert), Some(key)) = (&config.tls_cert, &config.tls_key) else {
        return Ok(Material::Off);
    };
    let Ok(name) = desk.name() else {
        return Ok(Material::Off);
    };
    if let Some(configured) = &config.tls_name {
        check_front_desk_name(configured, &name)
            .map_err(|mismatch| io::Error::new(io::ErrorKind::InvalidInput, mismatch))?;
    }
    let (Ok(cert), Ok(key)) = (fs::read(cert), fs::read(key)) else {
        return Ok(Material::Off);
    };
    Ok(match mjolnir_acme::install::pair(&cert, &key) {
        None => Material::Unsettled,
        Some(leaf) if !leaf.covers(&name) => Material::Off,
        Some(_) => Material::Ready { name, cert, key },
    })
}

/// Bind the TLS listener for one name and pair.
fn start(
    config: &Config,
    name: &str,
    cert: &[u8],
    key: &[u8],
) -> Result<(Server, Origin), TlsError> {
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
            certificate: cert.to_vec(),
            private_key: key.to_vec(),
        },
    )?;
    origin.port = server
        .server_addr()
        .to_ip()
        .expect("TCP TLS listener")
        .port();
    tracing::info!(%bind, name = %origin.name, "mjolnir-hello TLS listening");
    Ok((server, origin))
}

/// Keep the TLS listener matched to the node's name and the pair on disk,
/// forever. `serve` handles requests until the server is unblocked. Returns
/// at once when TLS is not configured. The plain-HTTP listener is never
/// touched.
///
/// The listener restarts when the name changes (a guild assigned, changed or
/// removed) or a new whole pair lands. A half-installed pair is waited out
/// rather than served, so one renewal is one restart.
pub fn supervise(
    config: &Config,
    desk: &FrontDesk,
    poll: Duration,
    serve: impl Fn(&Server, &Origin) + Sync,
) {
    if config.tls_cert.is_none() || config.tls_key.is_none() {
        return;
    }
    let mut reported = false;
    // Say so once, then keep trying quietly.
    let report = |reported: &mut bool, err: &TlsError| {
        if !*reported {
            tracing::warn!(%err, "TLS listener not started; will retry");
            *reported = true;
        }
    };
    loop {
        let loaded = match material(config, desk) {
            Ok(Material::Ready { name, cert, key }) => (name, cert, key),
            Ok(Material::Off | Material::Unsettled) => {
                std::thread::sleep(poll);
                continue;
            }
            Err(err) => {
                report(&mut reported, &err);
                std::thread::sleep(poll);
                continue;
            }
        };
        let (server, origin) = match start(config, &loaded.0, &loaded.1, &loaded.2) {
            Ok(started) => started,
            Err(err) => {
                // A port not yet released: retry soon.
                report(&mut reported, &err);
                std::thread::sleep(poll.min(Duration::from_secs(1)));
                continue;
            }
        };
        reported = false;
        let (done, finished) = mpsc::channel::<()>();
        std::thread::scope(|scope| {
            let server = &server;
            let loaded = &loaded;
            scope.spawn(move || {
                // Wake every `poll`; stop as soon as serving ends.
                while finished.recv_timeout(poll) == Err(RecvTimeoutError::Timeout) {
                    let now = material(config, desk);
                    let changed = match &now {
                        Ok(Material::Unsettled) => false,
                        Ok(Material::Ready { name, cert, key }) => {
                            (name, cert, key) != (&loaded.0, &loaded.1, &loaded.2)
                        }
                        Ok(Material::Off) | Err(_) => true,
                    };
                    if changed {
                        tracing::info!("TLS name or certificate changed; reloading");
                        server.unblock();
                        return;
                    }
                }
            });
            serve(server, &origin);
            drop(done);
        });
        // Dropping the server closes the listener; the next turn binds again
        // with whatever is current now.
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;
    use tiny_http::Header;

    // RFC 8032 test 1 seed (node label c5vttf3657cgyshy) in guild 11 x 32
    // (mesh label qevsfcwk), project zone.
    const SEED: &str = "9d61b19deffd5a60ba844af492ec2cc44449c5697b326919703bac031cae7f60";
    const GUILD: &str = "1111111111111111111111111111111111111111111111111111111111111111";
    const NAME: &str = "c5vttf3657cgyshy.qevsfcwk.mesh.worldtree.network";

    /// A node directory with an identity seed and a house.
    fn node_dir() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("secret"), format!("{SEED}\n")).unwrap();
        fs::write(dir.path().join("house-guild-id"), GUILD).unwrap();
        dir
    }

    /// hello's flags for a node in `dir`, plus `extra`.
    fn config_in(dir: &std::path::Path, extra: &[&str]) -> Config {
        let (cert, key) = (dir.join("hello.crt"), dir.join("hello.key"));
        let (secret, guild) = (dir.join("secret"), dir.join("house-guild-id"));
        let mut args = vec![
            "hello",
            "--tls-cert",
            cert.to_str().unwrap(),
            "--tls-key",
            key.to_str().unwrap(),
            "--node-secret",
            secret.to_str().unwrap(),
            "--house-guild-file",
            guild.to_str().unwrap(),
        ];
        args.extend_from_slice(extra);
        Config::parse_from(args)
    }

    fn put_pair(dir: &std::path::Path, name: &str) {
        use mjolnir_acme::{
            cert::{HostKey, fixtures::self_signed_pem},
            install::{TlsPaths, install},
        };
        let key = HostKey::generate().unwrap();
        let chain = self_signed_pem(&key, name, "250102040000Z", "20250402040000Z");
        let paths = TlsPaths {
            cert: dir.join("hello.crt"),
            key: dir.join("hello.key"),
        };
        install(&paths, chain.as_bytes(), &key, name, 1_735_790_400 + 86_400).unwrap();
    }

    fn is_ready(material: Result<Material, TlsError>) -> bool {
        matches!(material, Ok(Material::Ready { .. }))
    }

    #[test]
    fn tls_origin_optional_flags_and_default_paths() {
        let config = Config::parse_from(["hello"]);
        assert_eq!(config.bind, "127.0.0.1:8080");
        let desk = config.front_desk().unwrap();
        assert_eq!(material(&config, &desk).unwrap(), Material::Off);
        // The router layout: meshd's seed, the guild file, the project zone.
        assert_eq!(desk, FrontDesk::default());
        assert!(
            Config::parse_from(["hello", "--https-zone", "Not A Zone"])
                .front_desk()
                .is_err()
        );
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
        let dir = node_dir();
        let (cert, key) = (dir.path().join("hello.crt"), dir.path().join("hello.key"));
        let config = config_in(dir.path(), &["--tls-bind", "invalid-bind"]);
        let desk = config.front_desk().unwrap();
        let off = |config: &Config| material(config, &desk).unwrap() == Material::Off;
        assert!(off(&config));
        fs::write(&cert, "not a certificate").unwrap();
        assert!(off(&config));
        fs::remove_file(&cert).unwrap();
        fs::write(&key, "not a key").unwrap();
        assert!(off(&config));
        // Both present but not a pair: an install in flight, not "off".
        fs::write(&cert, "not a certificate").unwrap();
        assert_eq!(material(&config, &desk).unwrap(), Material::Unsettled);
        let mut config = config;
        config.tls_key = None;
        assert!(off(&config));
    }

    #[test]
    fn tls_name_is_derived_from_the_node_key_and_guild() {
        let dir = node_dir();
        let guild = dir.path().join("house-guild-id");
        let config = config_in(dir.path(), &[]);
        let desk = config.front_desk().unwrap();
        put_pair(dir.path(), NAME);
        let Material::Ready { name, .. } = material(&config, &desk).unwrap() else {
            panic!("a certificate for the derived name is served");
        };
        assert_eq!(name, NAME);

        // No guild: no name, so no TLS, certificate or not.
        fs::remove_file(&guild).unwrap();
        assert_eq!(material(&config, &desk).unwrap(), Material::Off);
        // The guild appears while hello runs: the name comes up.
        fs::write(&guild, GUILD).unwrap();
        assert!(is_ready(material(&config, &desk)));
        // Moved to another house: the certificate is for a name this node no
        // longer has, so nothing is served until one for the new name lands.
        fs::write(&guild, "22".repeat(32)).unwrap();
        assert_eq!(material(&config, &desk).unwrap(), Material::Off);
        let moved = desk.name().unwrap();
        put_pair(dir.path(), &moved);
        assert!(is_ready(material(&config, &desk)));
        fs::write(&guild, GUILD).unwrap();

        // A hand-written name is checked, never used: equal is fine...
        put_pair(dir.path(), NAME);
        assert!(is_ready(material(
            &config_in(dir.path(), &["--tls-name", NAME]),
            &desk
        )));
        // ...a name for another key or another house is refused.
        for wrong in [
            "74m6o7vk72fhhy42.qevsfcwk.mesh.worldtree.network",
            "c5vttf3657cgyshy.r54kslfk.mesh.worldtree.network",
            "c5vttf3657cgyshy.qevsfcwk.mesh.example.net",
        ] {
            let config = config_in(dir.path(), &["--tls-name", wrong]);
            assert!(material(&config, &desk).is_err(), "{wrong}");
        }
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
        assert!(script.contains("--tls-cert \"$tls_cert\" --tls-key \"$tls_key\""));
        // The name is derived on the node from these, never written down.
        assert!(!script.contains("tls_name"));
        assert!(script.contains("--node-secret \"$secret_file\""));
        assert!(
            script.contains("config_get secret_file    meshd secret_file  '/etc/mjolnir/secret'")
        );
        assert!(script.contains("config_get https_zone     https zone         ''"));
        assert!(script.contains("--https-zone \"$https_zone\""));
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

        let dir = node_dir();
        let paths = TlsPaths {
            cert: dir.path().join("hello.crt"),
            key: dir.path().join("hello.key"),
        };
        // The supervisor never returns; give it a config that outlives the test.
        let config: &'static Config = Box::leak(Box::new(config_in(
            dir.path(),
            &["--tls-bind", "127.0.0.1:0"],
        )));
        let desk: &'static FrontDesk = Box::leak(Box::new(config.front_desk().unwrap()));
        let ports = Arc::new(Mutex::new(Vec::new()));
        let seen = Arc::clone(&ports);
        std::thread::spawn(move || {
            supervise(config, desk, Duration::from_millis(40), |server, origin| {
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
        // The install renames the key before the chain; the half-replaced
        // pair in between is never served, so this is exactly one restart
        // (bead mjolnir-mesh-7fj8: listener 2 used to be that transient one).
        let second = put(&HostKey::generate().unwrap());
        assert!(second != first);
        assert!(presented_leaf(listener(2)) == second);
        std::thread::sleep(Duration::from_millis(200));
        assert_eq!(ports.lock().unwrap().len(), 2, "one renewal, one restart");

        // The node leaves its house: the listener goes. Back in: it returns.
        let guild = dir.path().join("house-guild-id");
        fs::remove_file(&guild).unwrap();
        std::thread::sleep(Duration::from_millis(200));
        assert_eq!(ports.lock().unwrap().len(), 2, "no name, no listener");
        fs::write(&guild, GUILD).unwrap();
        assert!(presented_leaf(listener(3)) == second);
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
        fs::write(root.join("house-guild-id"), GUILD).unwrap();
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
        // No name, zone or key in the issuance config: hello's front desk
        // gives both the listener and the issuance loop the same derived name.
        let mut settings = serde_json::json!({
            "directory_url": variable("PEBBLE_DIRECTORY_URL"),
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
            "--node-secret",
            root.join("node.secret").to_str().unwrap(),
            "--house-guild-file",
            root.join("house-guild-id").to_str().unwrap(),
            "--https-zone",
            "mesh.example.net",
            "--tls-bind",
            "127.0.0.1:0",
        ])));
        let desk: &'static FrontDesk = Box::leak(Box::new(config.front_desk().unwrap()));
        assert_eq!(desk.name().unwrap(), name);
        let ports = Arc::new(Mutex::new(Vec::new()));
        let seen = Arc::clone(&ports);
        std::thread::spawn(move || {
            supervise(config, desk, Duration::from_millis(40), |server, origin| {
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
        let outcome = Node::load(&root.join("https.json"), desk.clone())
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
