// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 World Tree Network Foundation and the Lightning Mesh contributors
// Lightning Mesh is dual-licensed (AGPL-3.0-or-later or commercial); see LICENSE
// and COMMERCIAL-LICENSE.md at the repository root.

//! `mjolnir-node` — gossip observer for the Lightning Mesh CRDT topic.
//!
//! This binary joins the mesh gossip topic and prints received CRDT messages
//! to stdout. It does NOT run babeld, TUN tunnels, or DNS — it is a gossip-only
//! observer that can run on any platform (macOS, Linux, containers).
//!
//! Subcommands:
//!   listen    join the gossip swarm, print received messages (default)
//!   id        print this node's EndpointId and address blob

use std::collections::HashSet;
use std::fs::OpenOptions;
use std::io::{self, Write};
use std::num::NonZeroU64;
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, Result};
use clap::{Parser, Subcommand};
use data_encoding::HEXLOWER;
use futures_lite::StreamExt;
use iroh::address_lookup::memory::MemoryLookup;
use iroh::endpoint::presets;
use iroh::protocol::Router;
use iroh::{Endpoint, EndpointAddr, EndpointId, RelayMode, RelayUrl, SecretKey};
use iroh_gossip::{Error as GossipError, Event, Gossip};
use iroh_mdns_address_lookup::MdnsAddressLookup;
use mjolnir_mesh::crdt::gossip::GossipMessage;
use mjolnir_mesh::crdt::sync::decode;
use mjolnir_mesh::roster::PeerRoster;
use serde_json::{Value, json};

use tracing::{error, info, warn};

/// Standalone iroh mesh node — gossip-only observer.
#[derive(Parser)]
#[command(name = "mjolnir-node", about = "Join the mjolnir-mesh gossip swarm")]
struct Cli {
    /// Path to the persisted node secret key (hex). Generated on first run if absent.
    #[arg(long, global = true)]
    secret_file: Option<PathBuf>,

    /// Disable iroh relays and dial peers directly.
    #[arg(long, global = true)]
    no_relay: bool,

    /// LAN-direct mode: discover peers via mDNS, no relay, no pkarr/DNS.
    /// For same-switch swarms. Implies --no-relay.
    #[arg(long, global = true)]
    lan: bool,

    /// Relay server URL(s) to use (repeatable). If omitted, uses WorldTree Edge
    /// (`https://edge.worldtree.network`). `RelayMode::Default` and
    /// `RelayMode::Staging` are n0 networks and are never selected.
    #[arg(long, global = true)]
    relay: Vec<String>,

    /// Peer roster: one 64-hex node id or base32 address blob per line.
    /// Not `deploy/openwrt/fleet-nodes.conf` (that file is pipe-separated).
    #[arg(long, global = true)]
    roster: Option<PathBuf>,

    /// A peer token: 64-hex node id or base32 address blob (repeatable). Merged with --roster.
    #[arg(long, global = true)]
    peer: Vec<String>,

    /// Emit versioned newline-delimited JSON on stdout. Diagnostics go to stderr.
    #[arg(long, global = true)]
    json: bool,

    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand)]
enum Command {
    /// Print this node's EndpointId and a shareable address blob.
    Id,
    /// Join the gossip swarm and print received messages (default).
    Listen(Capture),
}

#[derive(clap::Args, Default)]
struct Capture {
    /// Stop after this many successfully decoded gossip messages.
    #[arg(long)]
    count: Option<NonZeroU64>,
    /// Stop after this many seconds of listening, including time without peers.
    #[arg(long)]
    timeout_secs: Option<NonZeroU64>,
}

/// The fixed gossip topic for a mesh's CRDT overlay.
/// Same constant hash as mjolnir-meshd.
fn mesh_topic_id() -> iroh_gossip::TopicId {
    iroh_gossip::TopicId::from_bytes(*blake3::hash(b"mjolnir/mesh/crdt/v0").as_bytes())
}

#[tokio::main]
async fn main() -> Result<()> {
    use std::io::IsTerminal;
    let mut cli = Cli::parse();
    let writer = if cli.json {
        tracing_subscriber::fmt::writer::BoxMakeWriter::new(io::stderr)
    } else {
        tracing_subscriber::fmt::writer::BoxMakeWriter::new(io::stdout)
    };
    tracing_subscriber::fmt()
        .with_writer(writer)
        .with_ansi(std::io::stderr().is_terminal())
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .init();

    let secret = load_or_create_secret(cli.secret_file.as_deref())?;
    let no_relay = cli.no_relay || cli.lan;

    match cli
        .command
        .take()
        .unwrap_or(Command::Listen(Capture::default()))
    {
        Command::Id => {
            let endpoint = build_endpoint(secret, no_relay, cli.lan, &cli.relay).await?;
            wait_until_addressable(&endpoint, no_relay).await;
            print_identity(&endpoint, cli.json)?;
            endpoint.close().await;
        }
        Command::Listen(capture) => {
            run_listen(secret, &cli, &capture).await?;
        }
    }

    Ok(())
}

/// Load a persisted secret key from file, or generate and save a new one.
fn load_or_create_secret(path: Option<&Path>) -> Result<SecretKey> {
    let path = path.unwrap_or_else(|| Path::new(".mjolnir-node-secret"));

    if path.exists() {
        let hex_str = std::fs::read_to_string(path).context("read secret file")?;
        let key_bytes = HEXLOWER
            .decode(hex_str.trim().as_bytes())
            .context("secret file contains non-hex")?;
        anyhow::ensure!(
            key_bytes.len() == 32,
            "secret key must be 32 bytes (64 hex chars)"
        );
        let arr: [u8; 32] = key_bytes.try_into().unwrap();
        Ok(SecretKey::from(&arr))
    } else {
        let key = SecretKey::generate();
        let hex = HEXLOWER.encode(&key.to_bytes());
        write_new_secret(path, &hex)?;
        info!(path = %path.display(), "generated new node identity");
        Ok(key)
    }
}

/// Create the secret file at mode 0600. An empty parent (a relative filename
/// in the working directory) does not need `create_dir_all`.
fn write_new_secret(path: &Path, hex: &str) -> Result<()> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent).with_context(|| format!("create {}", parent.display()))?;
    }
    let mut opts = OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut file = opts
        .open(path)
        .with_context(|| format!("create {}", path.display()))?;
    file.write_all(hex.as_bytes())
        .context("write secret file")?;
    Ok(())
}

/// WorldTree Edge. Kept in step with `EDGE_RELAY_URL` in `mjolnir-meshd`.
const EDGE_RELAY_URL: &str = "https://edge.worldtree.network";

/// Empty `relays` is WorldTree Edge. `--no-relay` is [`RelayMode::Disabled`].
fn select_relay_mode(no_relay: bool, relays: &[String]) -> Result<RelayMode> {
    if no_relay {
        return Ok(RelayMode::Disabled);
    }
    let urls = if relays.is_empty() {
        vec![
            EDGE_RELAY_URL
                .parse::<RelayUrl>()
                .expect("https://edge.worldtree.network is a relay URL"),
        ]
    } else {
        relays
            .iter()
            .map(|s| s.parse::<RelayUrl>())
            .collect::<Result<Vec<_>, _>>()
            .context("invalid --relay URL")?
    };
    Ok(RelayMode::custom(urls))
}

/// Build an iroh Endpoint for the mesh.
///
/// `--lan` implies `--no-relay`: Minimal preset, mDNS, relays off.
/// Otherwise: N0 preset, pkarr/DNS + mDNS, WorldTree Edge unless `--relay`
/// or `--no-relay` says otherwise.
async fn build_endpoint(
    secret: SecretKey,
    no_relay: bool,
    lan: bool,
    relays: &[String],
) -> Result<Endpoint> {
    if lan {
        Endpoint::builder(presets::Minimal)
            .relay_mode(RelayMode::Disabled)
            .secret_key(secret)
            .address_lookup(MdnsAddressLookup::builder())
            .bind()
            .await
            .context("failed to bind LAN endpoint")
    } else {
        Endpoint::builder(presets::N0)
            .secret_key(secret)
            .address_lookup(MdnsAddressLookup::builder())
            .relay_mode(select_relay_mode(no_relay, relays)?)
            .bind()
            .await
            .context("failed to build endpoint")
    }
}

/// Wait until the endpoint has a usable address.
async fn wait_until_addressable(endpoint: &Endpoint, no_relay: bool) {
    if !no_relay {
        let _ = tokio::time::timeout(Duration::from_secs(5), endpoint.online()).await;
    }
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while endpoint.addr().is_empty() && std::time::Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    info!(addr = ?endpoint.addr(), "endpoint addressable");
}

/// Print this node's identity for sharing with peers.
fn record(event: &str, data: Value) -> Result<()> {
    let time = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)?;
    let line =
        json!({"version": 1, "time_ms": time.as_millis() as u64, "event": event, "data": data});
    writeln!(io::stdout().lock(), "{line}").context("write observer event")
}

fn print_identity(endpoint: &Endpoint, json_output: bool) -> Result<()> {
    let bytes = postcard::to_allocvec(&endpoint.addr()).context("encode endpoint address")?;
    let ticket = data_encoding::BASE32_NOPAD.encode(&bytes);
    if json_output {
        record(
            "identity",
            json!({"node_id": endpoint.id().to_string(), "ticket": ticket}),
        )
    } else {
        println!("node id: {}", endpoint.id());
        println!("address: {ticket}");
        Ok(())
    }
}

/// Accept a 64-hex node id (any case) or a base32-nopad postcard `EndpointAddr`.
/// A pipe-separated `fleet-nodes.conf` line is not a peer token.
fn parse_bootstrap_token(token: &str) -> Result<EndpointAddr> {
    let token = token.trim();
    if token.len() == 64 && token.bytes().all(|b| b.is_ascii_hexdigit()) {
        let id: EndpointId = token
            .to_ascii_lowercase()
            .parse()
            .context("parsing node id")?;
        return Ok(EndpointAddr::new(id));
    }
    let bytes = data_encoding::BASE32_NOPAD
        .decode(token.to_uppercase().as_bytes())
        .context("address blob is not valid base32")?;
    let addr: EndpointAddr = postcard::from_bytes(&bytes).context("deserializing address")?;
    Ok(addr)
}

/// Resolve the peer list from --roster file and --peer args.
fn resolve_peers(roster_path: Option<&Path>, peer_args: &[String]) -> Vec<String> {
    let mut peers: Vec<String> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();

    // Load from roster file
    if let Some(path) = roster_path {
        if path.exists() {
            match PeerRoster::load(path) {
                Ok(roster) => {
                    for entry in roster.peers() {
                        if seen.insert(entry.token.clone()) {
                            peers.push(entry.token.clone());
                        }
                    }
                }
                Err(e) => warn!(roster = %path.display(), "failed to load roster: {e}"),
            }
        } else {
            warn!(roster = %path.display(), "roster file not found");
        }
    }

    // Merge with --peer args
    for token in peer_args {
        if seen.insert(token.clone()) {
            peers.push(token.clone());
        }
    }

    peers
}

/// Run the gossip listen loop: join the topic and print received messages.
async fn run_listen(secret: SecretKey, cli: &Cli, capture: &Capture) -> Result<()> {
    let no_relay = cli.no_relay || cli.lan;
    let endpoint = build_endpoint(secret, no_relay, cli.lan, &cli.relay).await?;
    wait_until_addressable(&endpoint, no_relay).await;
    print_identity(&endpoint, cli.json)?;

    let self_id = endpoint.id();
    info!(node = %self_id, "starting gossip listen loop");

    // Resolve peer list
    let peer_ids = resolve_peers(cli.roster.as_deref(), &cli.peer);
    info!(peers = peer_ids.len(), "resolved peer list");

    // Gossip dials out. The router is what accepts inbound iroh-gossip connections.
    let gossip = Gossip::builder().spawn(endpoint.clone());
    let router = Router::builder(endpoint.clone())
        .accept(iroh_gossip::ALPN, gossip.clone())
        .spawn();

    let lookup = MemoryLookup::new();
    endpoint.address_lookup()?.add(lookup.clone());
    let mut bootstrap = HashSet::new();
    for token in &peer_ids {
        match parse_bootstrap_token(token) {
            Ok(addr) if addr.id != self_id => {
                bootstrap.insert(addr.id);
                lookup.add_endpoint_info(addr);
            }
            Ok(_) => {}
            Err(e) => warn!(token, "skipping unparseable roster entry: {e}"),
        }
    }

    // Join the mesh topic with bootstrap peers
    let topic = mesh_topic_id();
    info!(topic = %topic, bootstrap = bootstrap.len(), "joining mesh topic");

    let bootstrap_count = bootstrap.len();
    let mesh = match gossip
        .subscribe(topic, bootstrap.into_iter().collect())
        .await
    {
        Ok(mesh) => mesh,
        Err(e) => {
            error!(error = %e, "failed to subscribe to gossip topic");
            router.shutdown().await.context("gossip router shutdown")?;
            return Err(e).context("gossip subscribe failed");
        }
    };

    let result = observe(mesh, cli.json, bootstrap_count, capture).await;
    info!("shutting down...");
    router.shutdown().await.context("gossip router shutdown")?;
    result
}

async fn observe(
    mut mesh: impl futures_lite::Stream<Item = Result<Event, GossipError>> + Unpin,
    json_output: bool,
    bootstrap_count: usize,
    capture: &Capture,
) -> Result<()> {
    if json_output {
        record("listening", json!({"bootstrap_count": bootstrap_count}))?;
    }
    info!("listening for gossip messages (Ctrl-C to stop)");
    let deadline = async {
        match capture.timeout_secs {
            Some(seconds) => tokio::time::sleep(Duration::from_secs(seconds.get())).await,
            None => std::future::pending().await,
        }
    };
    tokio::pin!(deadline);
    let interrupt = tokio::signal::ctrl_c();
    tokio::pin!(interrupt);
    let mut count = 0u64;
    let reason = loop {
        let event = tokio::select! {
            biased;
            signal = &mut interrupt => {
                signal.context("wait for Ctrl-C")?;
                break "interrupt";
            }
            _ = &mut deadline => break "timeout",
            event = mesh.next() => event.context("gossip receive stream closed")?.context("gossip receive loop failed")?,
        };
        match event {
            Event::NeighborUp(peer) | Event::NeighborDown(peer) => {
                let up = matches!(event, Event::NeighborUp(_));
                if json_output {
                    record(
                        if up { "neighbor_up" } else { "neighbor_down" },
                        json!({"peer": peer.to_string()}),
                    )?;
                } else {
                    info!(%peer, "gossip: neighbor {}", if up { "up" } else { "down" });
                }
            }
            Event::Lagged => {
                warn!("observer lagged and missed gossip messages");
                if json_output {
                    record("lagged", json!({}))?;
                }
            }
            Event::Received(raw) => match decode(&raw.content) {
                Ok(message) => {
                    count += 1;
                    if json_output {
                        record(
                            "message",
                            json!({"count": count, "delivered_from": raw.delivered_from.to_string(), "message": message}),
                        )?;
                    } else {
                        log_message(&message, count);
                    }
                    if capture.count.is_some_and(|limit| limit.get() == count) {
                        break "count";
                    }
                }
                Err(error) => {
                    warn!(%error, "skipping malformed gossip payload");
                    if json_output {
                        record(
                            "decode_error",
                            json!({"delivered_from": raw.delivered_from.to_string(), "error": error.to_string()}),
                        )?;
                    }
                }
            },
            _ => {
                warn!("observer ignored an unrecognized gossip event");
            }
        }
    };
    if json_output {
        record("stopped", json!({"reason": reason, "count": count}))?;
    }
    Ok(())
}

fn log_message(msg: &GossipMessage, count: u64) {
    match msg {
        GossipMessage::LeaseUpdate(entry) => {
            info!(
                msg_count = count,
                mac = ?entry.mac,
                ip = ?entry.ip,
                hostname = ?entry.hostname,
                "lease update"
            );
        }
        GossipMessage::LeaseRelease { mac, hlc: _ } => {
            info!(msg_count = count, mac = ?mac, "lease release");
        }
        GossipMessage::DnsUpdate { hostname, entry } => {
            info!(
                msg_count = count,
                hostname,
                ip = ?entry.ip,
                "dns update"
            );
        }
        GossipMessage::ServiceUpdate { name, entry } => {
            info!(
                msg_count = count,
                name,
                ip = ?entry.ip,
                port = entry.port,
                "service update"
            );
        }
        GossipMessage::SubnetClaimUpdate { cidr, entry } => {
            info!(
                msg_count = count,
                cidr,
                owner = %entry.owner_node_id,
                "subnet claim update"
            );
        }
        GossipMessage::SubnetClaimRelease { cidr, hlc: _ } => {
            info!(msg_count = count, cidr, "subnet claim release");
        }
        GossipMessage::PeerAddrUpdate { node_id, entry } => {
            info!(
                msg_count = count,
                node_id,
                addrs = ?entry.direct_addrs,
                "peer address update"
            );
        }
        GossipMessage::UserUpdate { username, entry } => {
            info!(
                msg_count = count,
                username,
                display = %entry.display_name,
                "user update"
            );
        }
        GossipMessage::ServicePublishV2 { name, entry } => {
            info!(
                msg_count = count,
                name,
                owner = %entry.owner_node_id,
                "service publish v2"
            );
        }
        GossipMessage::ServiceUnpublishV2 {
            name,
            owner_node_id,
            hlc: _,
        } => {
            info!(
                msg_count = count,
                name,
                owner = owner_node_id,
                "service unpublish v2"
            );
        }
        GossipMessage::LivenessBeacon {
            node_id,
            incarnation,
            counter,
            egress,
        } => {
            info!(
                msg_count = count,
                node_id,
                incarnation,
                counter,
                egress = ?egress,
                "liveness beacon"
            );
        }
        GossipMessage::NodeNameAnnounce { node_id, entry } => {
            info!(
                msg_count = count,
                node_id,
                name = %entry.name,
                "node name announce"
            );
        }
        GossipMessage::LeasedNamePublish { name, entry: _ } => {
            info!(msg_count = count, name, "leased name publish");
        }
        GossipMessage::NeighbourReportUpdate(entry) => {
            info!(msg_count = count, node_id = %entry.node_id, ssid = %entry.ssid, bssid = ?entry.bssid, "neighbour report");
        }
        GossipMessage::IrohDialPublish { entry } => {
            info!(msg_count = count, endpoint = %entry.endpoint_id, ip = %entry.ip, port = entry.port, "iroh dial publish");
        }
        GossipMessage::CoordinateAnnounce { node_id, entry } => {
            info!(
                msg_count = count,
                node_id,
                lat = entry.lat_e7,
                lon = entry.lon_e7,
                "coordinate announce"
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn closed_stream_ends_listener_with_error() {
        let error = observe(futures_lite::stream::empty(), false, 0, &Capture::default())
            .await
            .unwrap_err();
        assert_eq!(error.to_string(), "gossip receive stream closed");
    }

    const HEX64: &str = "a1b2c3d4e5f6a1b2c3d4e5f6a1b2c3d4e5f6a1b2c3d4e5f6a1b2c3d4e5f6a1b2";

    // ---------------------------------------------------------------------------
    // mesh_topic_id — deterministic topic hash
    // ---------------------------------------------------------------------------

    #[test]
    fn empty_relay_list_is_edge() {
        let mode = select_relay_mode(false, &[]).unwrap();
        let edge: RelayUrl = EDGE_RELAY_URL.parse().unwrap();
        assert_eq!(mode, RelayMode::custom([edge]));
        assert_ne!(mode, RelayMode::Staging);
        assert_ne!(mode, RelayMode::Default);
    }

    #[test]
    fn explicit_relay_replaces_edge() {
        let mode = select_relay_mode(false, &["https://relay.example".into()]).unwrap();
        let want: RelayUrl = "https://relay.example".parse().unwrap();
        assert_eq!(mode, RelayMode::custom([want]));
    }

    #[test]
    fn mesh_topic_id_is_deterministic() {
        let a = mesh_topic_id();
        let b = mesh_topic_id();
        assert_eq!(a, b, "topic id must be deterministic");
    }

    #[test]
    fn mesh_topic_id_is_not_empty() {
        let topic = mesh_topic_id();
        let bytes = topic.as_bytes();
        assert_eq!(bytes.len(), 32, "topic id must be 32 bytes");
        assert!(
            bytes.iter().any(|&b| b != 0),
            "topic id must not be all zeros"
        );
    }

    // ---------------------------------------------------------------------------
    // load_or_create_secret — identity persistence
    // ---------------------------------------------------------------------------

    #[test]
    fn load_secret_creates_file_on_first_call() {
        let dir = tempfile::tempdir().unwrap();
        let secret_path = dir.path().join("secret.hex");
        assert!(
            !secret_path.exists(),
            "secret file must not exist before first call"
        );

        let key = load_or_create_secret(Some(secret_path.as_path())).unwrap();

        assert!(
            secret_path.exists(),
            "secret file must be created on first call"
        );
        let hex_str = std::fs::read_to_string(&secret_path).unwrap();
        let decoded = HEXLOWER.decode(hex_str.trim().as_bytes()).unwrap();
        assert_eq!(decoded.len(), 32, "secret file must contain 32 bytes");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&secret_path)
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o600, "secret file must be mode 0600");
        }
        // Re-loaded key must equal the generated key
        let reloaded = load_or_create_secret(Some(secret_path.as_path())).unwrap();
        assert_eq!(key.to_bytes(), reloaded.to_bytes());
    }

    #[test]
    fn load_secret_reuses_existing_file() {
        let dir = tempfile::tempdir().unwrap();
        let secret_path = dir.path().join("secret.hex");

        // Generate and save the first key
        let key1 = load_or_create_secret(Some(secret_path.as_path())).unwrap();

        // Load again — must return the same key
        let key2 = load_or_create_secret(Some(secret_path.as_path())).unwrap();
        assert_eq!(
            key1.to_bytes(),
            key2.to_bytes(),
            "reloading must return the same key"
        );
    }

    #[test]
    fn load_secret_from_nonexistent_path_returns_error() {
        let result = load_or_create_secret(Some(Path::new("/nonexistent/path/secret.hex")));
        assert!(result.is_err(), "must error on nonexistent path");
    }

    #[test]
    fn load_secret_with_nonhex_content_returns_error() {
        let dir = tempfile::tempdir().unwrap();
        let secret_path = dir.path().join("secret.hex");
        std::fs::write(&secret_path, "not-valid-hex-at-all!!!").unwrap();

        let result = load_or_create_secret(Some(secret_path.as_path()));
        assert!(
            result.is_err(),
            "non-hex content must produce a decode error"
        );
    }

    #[test]
    fn load_secret_with_wrong_length_returns_error() {
        let dir = tempfile::tempdir().unwrap();
        let secret_path = dir.path().join("secret.hex");
        // 20 bytes hex (40 chars) — too short
        std::fs::write(&secret_path, "a1b2c3d4e5f6a1b2c3d4e5f6a1b2c3d4e5f6a1b2").unwrap();

        let result = load_or_create_secret(Some(secret_path.as_path()));
        assert!(
            result.is_err(),
            "wrong-length key must produce a length error"
        );
    }

    #[test]
    fn load_secret_creates_parent_directory() {
        let dir = tempfile::tempdir().unwrap();
        let secret_path = dir.path().join("subdir/nested/secret.hex");

        let key = load_or_create_secret(Some(secret_path.as_path())).unwrap();

        assert!(secret_path.exists());
        // Verify we can reload from the same path
        let key2 = load_or_create_secret(Some(secret_path.as_path())).unwrap();
        assert_eq!(key.to_bytes(), key2.to_bytes());
    }

    // ---------------------------------------------------------------------------
    // resolve_peers — peer list resolution
    // ---------------------------------------------------------------------------

    #[test]
    fn resolve_peers_empty_returns_empty() {
        let peers = resolve_peers(None, &[]);
        assert!(peers.is_empty());
    }

    #[test]
    fn resolve_peers_single_peer_arg() {
        let peers = resolve_peers(None, &[HEX64.to_string()]);
        assert_eq!(peers, vec![HEX64.to_string()]);
    }

    #[test]
    fn resolve_peers_deduplicates_peer_args() {
        let peers = resolve_peers(None, &[HEX64.to_string(), HEX64.to_string()]);
        assert_eq!(peers.len(), 1);
        assert_eq!(peers[0], HEX64);
    }

    #[test]
    fn resolve_peers_merges_roster_and_peer_args() {
        let dir = tempfile::tempdir().unwrap();
        let roster_path = dir.path().join("roster.txt");
        std::fs::write(&roster_path, format!("{HEX64}\n{HEX64}  duplicate\n")).unwrap();

        let peers = resolve_peers(Some(roster_path.as_path()), &[HEX64.to_string()]);
        // Roster provides HEX64 (first-wins dedup), peer arg is deduped against roster
        assert_eq!(peers.len(), 1);
        assert_eq!(peers[0], HEX64);
    }

    #[test]
    fn resolve_peers_roster_file_not_found_warns_and_continues() {
        let peers = resolve_peers(Some(Path::new("/nonexistent/roster.txt")), &[]);
        assert!(peers.is_empty());
    }

    // ---------------------------------------------------------------------------
    #[test]
    fn parse_bootstrap_token_accepts_node_id_any_case() {
        let id = SecretKey::generate().public();
        let hex = id.to_string();
        assert_eq!(hex.len(), 64);
        assert_eq!(parse_bootstrap_token(&hex).unwrap().id, id);
        assert_eq!(
            parse_bootstrap_token(&hex.to_ascii_uppercase()).unwrap().id,
            id
        );
    }

    #[test]
    fn parse_bootstrap_token_rejects_fleet_line() {
        let line = "wr3000s-a|10.42.242.1|a1b2c3d4e5f6a1b2c3d4e5f6a1b2c3d4e5f6a1b2c3d4e5f6a1b2c3d4e5f6a1b2|10.254.242.84";
        assert!(
            parse_bootstrap_token(line).is_err(),
            "fleet-nodes.conf is pipe-separated and is not a roster"
        );
    }

    #[test]
    fn mesh_topic_id_differs_from_random_hash() {
        let topic = mesh_topic_id();
        let random_hash = blake3::hash(b"random-string-not-mjolnir-mesh");
        assert_ne!(
            topic.as_bytes(),
            random_hash.as_bytes(),
            "topic id must be based on the mjolnir/mesh/crdt/v0 seed"
        );
    }
}
