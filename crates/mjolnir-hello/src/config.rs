//! CLI configuration.
//!
//! Dev defaults are safe for a laptop (`127.0.0.1:8080`); the OpenWrt procd
//! service (S7, bead mjolnir-mesh-eei) overrides `--bind` to the node's LAN
//! gateway IP:80. `--directory-file` and `--spool-dir` are the daemon seams
//! from docs/network-coordination/hello-mesh-service.md §1/§3: `mjolnir-meshd`
//! writes the former, `mjolnir-hello` writes into the latter for the daemon to
//! ingest (S4). Neither is read/written yet in this scaffold story.

use std::path::PathBuf;

use clap::Parser;

#[derive(Parser, Debug, Clone)]
#[command(
    name = "mjolnir-hello",
    about = "hello.mesh front desk: static frontend + read-only mesh API"
)]
pub struct Config {
    /// Address to bind the HTTP server to. The node's procd service overrides
    /// this to the LAN gateway IP:80; the dev default is loopback-only.
    #[arg(long, default_value = "127.0.0.1:8080")]
    pub bind: String,

    /// Enable TLS with this PEM certificate chain; omit the value to use
    /// /etc/mjolnir/hello.crt. TLS requires both certificate and key flags.
    #[arg(long, num_args = 0..=1, default_missing_value = "/etc/mjolnir/hello.crt")]
    pub tls_cert: Option<PathBuf>,

    /// PEM private key; omit the value to use /etc/mjolnir/hello.key.
    #[arg(long, num_args = 0..=1, default_missing_value = "/etc/mjolnir/hello.key")]
    pub tls_key: Option<PathBuf>,

    /// TLS listening address (defaults to the --bind host on port 443).
    #[arg(long)]
    pub tls_bind: Option<String>,

    /// The single `<node-key-label>.<mesh-label>.<zone>` DNS name accepted by
    /// the TLS listener.
    #[arg(long)]
    pub tls_name: Option<String>,

    /// Obtain and renew this origin's certificate, as described by this JSON
    /// file (issuer directory URL, name, DNS provider, key file paths). The
    /// TLS listener picks up each new certificate without a restart.
    #[arg(long)]
    pub https_config: Option<PathBuf>,

    /// With --https-config: run one issuance/renewal pass and exit instead of
    /// serving. Exit status is non-zero if the pass failed.
    #[arg(long, requires = "https_config")]
    pub https_once: bool,

    /// Path to the read-only directory projection that `mjolnir-meshd` writes
    /// (address book + subnet claims, and services once mjolnir-mesh-e21
    /// lands). Consumed by the S3 `/api/directory` and `/api/node` endpoints.
    #[arg(long, default_value = "/var/run/mjolnir/directory.json")]
    pub directory_file: PathBuf,

    /// Path to the read-only radio-telemetry projection that `mjolnir-meshd`
    /// writes on a ~10s cadence (bead ng9): local mesh interface channel/freq,
    /// peer stations, and the mesh path table. Consumed by `GET /api/radio`.
    /// Default MUST match `mjolnir-meshd`'s (sibling of `directory.json`).
    #[arg(long, default_value = "/var/run/mjolnir/radio.json")]
    pub radio_file: PathBuf,

    /// Spool directory `mjolnir-hello` drops identity submissions into for
    /// `mjolnir-meshd` to validate and gossip. Consumed by the S4
    /// `POST /api/identity` endpoint.
    #[arg(long, default_value = "/var/run/mjolnir/pending")]
    pub spool_dir: PathBuf,

    /// Override the embedded static bundle with a directory on disk, for fast
    /// frontend dev iteration without rebuilding this binary.
    #[arg(long)]
    pub static_root: Option<PathBuf>,
}
