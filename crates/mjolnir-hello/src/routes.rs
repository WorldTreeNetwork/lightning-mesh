//! Request routing and handlers.
//!
//! Routing is factored into a pure function (`route`) that maps a method +
//! path to a `RouteResponse`, independent of `tiny_http`'s request/response
//! types. This keeps the routing/handler logic unit-testable without binding
//! a real socket; `server.rs` is the thin adapter that drives `tiny_http` and
//! translates `RouteResponse` into wire responses.

use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr};
use std::path::Path;
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime};

use data_encoding::HEXLOWER;
use ed25519_dalek::{Signature, Verifier, VerifyingKey};
use mjolnir_mesh::{
    AppMarker, IrohDialEntry, iroh_dial_source_at_cap, lookup_iroh_dial_json, unix_now_ms,
    validate_app_marker, validate_iroh_dial,
};
use rand::RngCore;
use serde::{Deserialize, Serialize};

use crate::assets::{INDEX_HTML, StaticAssets};
use crate::portal::{self, OFFLINE_PORTAL_HTML, PortalReleases, Probe};

/// How long an issued challenge remains redeemable.
const CHALLENGE_TTL: Duration = Duration::from_secs(5 * 60);

/// In-memory store of issued, not-yet-consumed challenges: hex nonce ->
/// issue time. `mjolnir-hello` runs a single-threaded request loop, but the
/// `Mutex` keeps the store safely shareable if that ever changes.
pub type ChallengeStore = Mutex<HashMap<String, Instant>>;

pub fn new_challenge_store() -> ChallengeStore {
    Mutex::new(HashMap::new())
}

/// Empty directory projection, served whenever `directory.json` is missing
/// or unreadable and no last-good copy exists yet.
const EMPTY_DIRECTORY: &str =
    r#"{"version":1,"node":null,"neighbors":[],"identities":[],"services":[]}"#;

/// Empty radio-telemetry doc (bead ng9), served whenever `radio.json` is
/// missing/unreadable and there is no last-good copy — e.g. a node with no
/// 802.11s mesh interface, where `mjolnir-meshd` writes no `radio.json` at all.
/// Same schema (v1) as a live snapshot, just with nulls and empty tables.
const EMPTY_RADIO: &str = r#"{"version":1,"backhaul_addr":null,"mesh_if":null,"mesh_mac":null,"channel":null,"freq_mhz":null,"collected_at_unix":null,"stations":[],"mpaths":[]}"#;

/// Last-good body of a daemon-written JSON file, keyed off the file's mtime so
/// a request only re-reads when it changed.
#[derive(Debug, Default)]
struct CachedFile {
    mtime: Option<SystemTime>,
    body: Option<String>,
}

/// Read (or serve cached) a daemon-written JSON file as a raw string, keyed on
/// mtime. On read failure, serves the last-good body — or `empty` when there
/// isn't one — without clobbering the cached mtime, so a transient stat/read
/// race can't drop a known-good snapshot. Shared by [`DirectoryCache`] and
/// [`RadioCache`]; the only difference between them is the `empty` fallback.
fn read_cached(inner: &Mutex<CachedFile>, path: &Path, empty: &str) -> String {
    let mtime = std::fs::metadata(path)
        .and_then(|meta| meta.modified())
        .ok();

    let mut cached = inner.lock().expect("file cache poisoned");

    if (mtime.is_none() || mtime != cached.mtime)
        && let Ok(contents) = std::fs::read_to_string(path)
    {
        cached.mtime = mtime;
        cached.body = Some(contents);
    }

    cached.body.clone().unwrap_or_else(|| empty.to_string())
}

/// Cached last-good read of the daemon-written `directory.json`. Falls back to
/// (and remembers) [`EMPTY_DIRECTORY`] when the file is missing/unreadable and
/// there is no prior last-good snapshot.
#[derive(Debug, Default)]
pub struct DirectoryCache {
    inner: Mutex<CachedFile>,
}

impl DirectoryCache {
    pub fn new() -> Self {
        Self::default()
    }

    /// Read (or serve cached) directory.json contents as a raw JSON string.
    pub(crate) fn read(&self, path: &Path) -> String {
        read_cached(&self.inner, path, EMPTY_DIRECTORY)
    }
}

/// Cached last-good read of the daemon-written `radio.json` (bead ng9). Mirrors
/// [`DirectoryCache`]; falls back to [`EMPTY_RADIO`] when the file is
/// missing/unreadable and there is no prior last-good snapshot.
#[derive(Debug, Default)]
pub struct RadioCache {
    inner: Mutex<CachedFile>,
}

impl RadioCache {
    pub fn new() -> Self {
        Self::default()
    }

    /// Read (or serve cached) radio.json contents as a raw JSON string.
    fn read(&self, path: &Path) -> String {
        read_cached(&self.inner, path, EMPTY_RADIO)
    }
}

#[derive(Debug, Deserialize)]
struct IdentityRequest {
    pubkey: String,
    sig: String,
    challenge: String,
    #[serde(default)]
    label: Option<String>,
    /// X25519 encapsulation key that would hold an access-node wrap.
    /// Absent means this login is not a guild event.
    #[serde(default)]
    wrap_recipient: Option<String>,
}

#[derive(Debug, Serialize)]
struct IdentityRecord<'a> {
    pubkey: &'a str,
    sig: &'a str,
    challenge: &'a str,
    label: &'a Option<String>,
}

/// Subdirectory of the identity spool that holds name-claim submissions
/// (bead mjolnir-mesh-lex). Kept OUT of the top-level spool dir on purpose:
/// meshd's identity sweep globs `spool_dir/*.json` non-recursively, so a
/// sibling `names/` subdir is invisible to it — the name-claim sweep (a
/// separate meshd stage, bead 71x) reads `spool_dir/names/*.json` instead.
const NAME_SPOOL_SUBDIR: &str = "names";

/// Domain-separation prefix for the bytes a name-claim signs. The identity
/// ceremony signs the raw nonce; a name claim signs a *distinct* preimage that
/// binds the nonce to the claimed name+port, so (a) a signature captured from
/// the identity ceremony can never be replayed as a name claim, and (b) a MITM
/// cannot swap the name/port under an otherwise-valid signature. The client
/// must sign exactly [`name_claim_signing_message`]'s bytes.
const NAME_CLAIM_DOMAIN: &str = "mjolnir-name-claim:v1";

#[derive(Debug, Deserialize)]
struct NameClaimRequest {
    pubkey: String,
    sig: String,
    challenge: String,
    /// The flat `.mesh` name to claim (single DNS label, e.g. `walkie-talkie`).
    name: String,
    /// Port the claimant listens on; folded into the signed message. Absent →
    /// `0` (an A-only claim, no SRV).
    #[serde(default)]
    port: Option<u16>,
    /// Target address the name should resolve to. Self-reported by the claimant
    /// (a server knows its own lease IP); NOT covered by the signature, so it is
    /// node-vouched, not key-authenticated — meshd sanity-checks it at ingest.
    /// Absent for a browser client that can't determine its own LAN IP; meshd
    /// then falls back to the request's source address (bead 71x). Kept out of
    /// the signed message so the shipped ceremony's preimage is unchanged.
    #[serde(default)]
    ip: Option<IpAddr>,
    /// URL scheme the claimant serves at `ip:port` (`"https"`/`"http"`), so the
    /// front desk can list the name as a clickable app link instead of a bare
    /// address (mjolnir-mesh-kgq). Self-reported and, like `ip`, kept OUT of the
    /// signed message — the v1 ceremony preimage is unchanged. `#[serde(default)]`
    /// so an older client that omits it still claims (name renders non-clickable).
    #[serde(default)]
    scheme: Option<String>,
    /// Mini-app marker. Self-reported and, like `ip` and `scheme`, NOT part of
    /// [`name_claim_signing_message`]. Absent → plain service. Omitted `path`
    /// means `/`. An invalid marker is rejected before anything is spooled.
    #[serde(default)]
    app: Option<NameClaimApp>,
}

/// Unsigned `app` object on `POST /api/name-claim`. Absent `path` means `/`.
#[derive(Debug, Deserialize)]
struct NameClaimApp {
    v: u8,
    #[serde(default)]
    path: Option<String>,
}

/// What meshd's name-claim sweep (bead 71x) ingests. Unlike [`IdentityRecord`],
/// this carries the `sig` as a LOAD-BEARING field: the name lane is trustless,
/// so the signature is gossiped into the CRDT and every node re-verifies it
/// against `pubkey` over [`name_claim_signing_message`] — a node cannot forge a
/// key-owned claim the way it could a `/users` record.
#[derive(Debug, Serialize)]
struct NameClaimRecord<'a> {
    pubkey: &'a str,
    sig: &'a str,
    challenge: &'a str,
    name: &'a str,
    port: u16,
    /// Self-reported target IP (see [`NameClaimRequest::ip`]); `null` when the
    /// claimant didn't supply one and meshd should use the source address.
    ip: Option<IpAddr>,
    /// Self-reported URL scheme (see [`NameClaimRequest::scheme`]); `null` when
    /// the claimant didn't supply one (the name then lists as a bare address).
    #[serde(skip_serializing_if = "Option::is_none")]
    scheme: &'a Option<String>,
    /// Canonical mini-app marker. Omitted entirely when the claim is not an app,
    /// so a renewal without `app` clears the marker at ingest.
    #[serde(skip_serializing_if = "Option::is_none")]
    app: Option<AppMarker>,
}

/// The exact bytes a name claim signs: the domain prefix, the hex challenge,
/// the (already-normalized) name, and the port, newline-separated. Shared by
/// the client (to sign) and the server (to verify) — they MUST agree byte for
/// byte, so the name is required to be pre-normalized (see [`submit_name_claim`])
/// rather than normalized here, keeping the browser from having to reproduce
/// meshd's normalization to know what it signed.
fn owner_claim(body: &[u8]) -> RouteResponse {
    let relayed = crate::claim_relay::forward_to_meshd(body);
    RouteResponse {
        status: relayed.status,
        content_type: relayed.content_type,
        body: relayed.body,
        cors: true,
        frame_ancestors_self: false,
    }
}

fn name_claim_signing_message(challenge_hex: &str, name: &str, port: u16) -> Vec<u8> {
    format!("{NAME_CLAIM_DOMAIN}\n{challenge_hex}\n{name}\n{port}").into_bytes()
}

#[derive(Debug, PartialEq, Eq)]
pub struct RouteResponse {
    pub status: u16,
    pub content_type: &'static str,
    pub body: Vec<u8>,
    /// When set, the adapter emits `Access-Control-Allow-Origin: *`. The
    /// browser topology view (bead ng9) aggregates `GET /api/*` from OTHER
    /// nodes' overlay addresses, so those reads must be cross-origin-readable.
    pub cors: bool,
    /// When set, the adapter emits `Content-Security-Policy: frame-ancestors 'self'`.
    /// SPA/static hello.mesh HTML only — never `/api/*`, `PORTAL_HTML`, or
    /// probe success bodies (ncy.4).
    pub frame_ancestors_self: bool,
}

impl RouteResponse {
    fn json(status: u16, body: impl Into<String>) -> Self {
        RouteResponse {
            status,
            content_type: "application/json",
            body: body.into().into_bytes(),
            cors: false,
            frame_ancestors_self: false,
        }
    }

    fn html(status: u16, body: Vec<u8>) -> Self {
        RouteResponse {
            status,
            content_type: "text/html; charset=utf-8",
            body,
            cors: false,
            frame_ancestors_self: false,
        }
    }

    /// A JSON body served with a caller-chosen `Content-Type` (e.g.
    /// `application/captive+json` per RFC 8908), rather than the default
    /// `application/json`.
    fn json_typed(status: u16, content_type: &'static str, body: impl Into<String>) -> Self {
        RouteResponse {
            status,
            content_type,
            body: body.into().into_bytes(),
            cors: false,
            frame_ancestors_self: false,
        }
    }

    /// Serve a static asset with a Content-Type derived from its path
    /// extension. Load-bearing for the SvelteKit bundle: a `.js` ES module
    /// served as `text/html` is refused by the browser, leaving a blank page.
    fn asset(status: u16, path: &str, body: Vec<u8>) -> Self {
        RouteResponse {
            status,
            content_type: content_type_for(path),
            body,
            cors: false,
            frame_ancestors_self: false,
        }
    }
}

/// Map a path's file extension to a Content-Type. Covers what the SvelteKit
/// static build emits; unknown extensions fall back to octet-stream.
fn content_type_for(path: &str) -> &'static str {
    match path.rsplit('.').next() {
        Some("html") => "text/html; charset=utf-8",
        Some("js") | Some("mjs") => "text/javascript; charset=utf-8",
        Some("css") => "text/css; charset=utf-8",
        Some("json") | Some("map") => "application/json",
        Some("webmanifest") => "application/manifest+json",
        Some("svg") => "image/svg+xml",
        Some("png") => "image/png",
        Some("webp") => "image/webp",
        Some("ico") => "image/x-icon",
        Some("woff2") => "font/woff2",
        Some("woff") => "font/woff",
        Some("ttf") => "font/ttf",
        Some("txt") => "text/plain; charset=utf-8",
        _ => "application/octet-stream",
    }
}

/// `Cache-Control` for a request path, when it must not be reused unchecked.
/// The service worker script and the manifest decide what an installed front
/// desk runs, so the browser revalidates them on every fetch
/// (add-installable-front-desk). Everything else keeps today's behaviour.
pub fn cache_control_for(path: &str) -> Option<&'static str> {
    let path = path.split(['?', '#']).next().unwrap_or(path);
    (path == "/service-worker.js" || path.ends_with(".webmanifest")).then_some("no-cache")
}

/// `GET /api/health` — liveness for the deploy health-gate.
fn health() -> RouteResponse {
    RouteResponse::json(200, r#"{"status":"ok"}"#)
}

/// `GET /api/captive-portal` — RFC 8908 CAPPORT API response (beads
/// mjolnir-mesh-5eo, a0u), advertised via DHCP option 114.
///
/// Portal state describes the router's forwarding state. It never describes a
/// client action: online is immediately open; offline offers the local mesh.
fn captive_portal(internet_available: bool) -> RouteResponse {
    RouteResponse::json_typed(
        200,
        "application/captive+json",
        format!(
            r#"{{"captive":{},"user-portal-url":"http://hello.mesh/","venue-info-url":"http://hello.mesh/"}}"#,
            !internet_available
        ),
    )
}

/// `POST /api/portal/pass` — take the pass-through (bead a0u).
///
/// Retained for compatibility with cached copies of the former portal. It may
/// record the client, but release state does not override current routing.
/// Returns 200 even when the client address is unknown.
fn portal_pass(releases: &PortalReleases, client_ip: Option<IpAddr>) -> RouteResponse {
    if let Some(ip) = client_ip {
        portal::release(releases, ip);
    } else {
        tracing::warn!("portal pass-through with no client address — cannot record release");
    }
    RouteResponse::json(200, r#"{"released":true}"#)
}

/// Answer a client-OS connectivity probe (bead a0u).
///
/// Online clients get the byte-exact payload their OS expects. Offline clients
/// get a self-contained explanation and a link to the local front desk.
fn probe_response(probe: Probe, internet_available: bool) -> RouteResponse {
    if !internet_available {
        return RouteResponse::html(200, OFFLINE_PORTAL_HTML.as_bytes().to_vec());
    }
    let (status, content_type, body) = probe.success();
    RouteResponse {
        status,
        content_type,
        body: body.to_vec(),
        cors: false,
        frame_ancestors_self: false,
    }
}

/// `GET /api/directory` — serve `directory.json` verbatim (cached, last-good
/// on read failure, empty-but-valid directory if there's no last-good copy).
fn directory(cache: &DirectoryCache, directory_file: &Path) -> RouteResponse {
    RouteResponse::json(200, cache.read(directory_file))
}

/// `GET /api/apps` — serialize only the background refresher's in-memory
/// snapshot. App-host I/O never occurs on the request thread.
fn apps() -> RouteResponse {
    RouteResponse::json(200, crate::apps::global_cache().response_json())
}

/// `GET /api/radio` — serve `radio.json` verbatim (bead ng9): cached, last-good
/// on read failure, empty-but-valid radio doc if there's no last-good copy
/// (e.g. a node with no mesh interface).
fn radio(cache: &RadioCache, radio_file: &Path) -> RouteResponse {
    RouteResponse::json(200, cache.read(radio_file))
}

/// `GET /api/node` — extract just the `node` section of the directory, for
/// the "you are here" header. Missing/null node -> `{}`.
fn node(cache: &DirectoryCache, directory_file: &Path) -> RouteResponse {
    let body = cache.read(directory_file);
    let value: serde_json::Value = match serde_json::from_str(&body) {
        Ok(value) => value,
        Err(_) => return RouteResponse::json(200, "{}"),
    };
    let node = value
        .get("node")
        .cloned()
        .unwrap_or(serde_json::Value::Null);
    let node = if node.is_null() {
        serde_json::json!({})
    } else {
        node
    };
    RouteResponse::json(200, node.to_string())
}

/// Serve the static bundle (embedded, or `--static-root` override for dev),
/// with SPA fallback to `index.html` for any path that isn't a known asset —
/// the SvelteKit app owns client-side routing.
fn serve_static(path: &str, static_root: Option<&Path>) -> RouteResponse {
    let asset_path = path.trim_start_matches('/');
    let asset_path = if asset_path.is_empty() {
        INDEX_HTML
    } else {
        asset_path
    };

    if let Some(root) = static_root {
        if let Ok(bytes) = std::fs::read(root.join(asset_path)) {
            return RouteResponse::asset(200, asset_path, bytes);
        }
        if let Ok(bytes) = std::fs::read(root.join(INDEX_HTML)) {
            return RouteResponse::html(200, bytes);
        }
        return RouteResponse::html(404, b"not found".to_vec());
    }

    if let Some(file) = StaticAssets::get(asset_path) {
        return RouteResponse::asset(200, asset_path, file.data.into_owned());
    }
    match StaticAssets::get(INDEX_HTML) {
        Some(file) => RouteResponse::html(200, file.data.into_owned()),
        None => RouteResponse::html(404, b"not found".to_vec()),
    }
}

/// `GET /api/challenge` — issue a fresh single-use nonce, hex-encoded.
fn issue_challenge(challenges: &ChallengeStore) -> RouteResponse {
    let mut nonce = [0u8; 32];
    rand::rng().fill_bytes(&mut nonce);
    let hex = HEXLOWER.encode(&nonce);

    let mut store = challenges.lock().expect("challenge store poisoned");
    // Opportunistically sweep expired entries so the map doesn't grow
    // unbounded.
    store.retain(|_, issued_at| issued_at.elapsed() < CHALLENGE_TTL);
    store.insert(hex.clone(), Instant::now());
    drop(store);

    RouteResponse::json(200, format!(r#"{{"challenge":"{hex}"}}"#))
}

fn bad_request(msg: &str) -> RouteResponse {
    RouteResponse::json(400, format!(r#"{{"error":"{msg}"}}"#))
}

/// `POST /api/identity` — validate a signed challenge response and, on
/// success, spool the submission for `mjolnir-meshd` to ingest. The server
/// holds no private key; it only verifies a signature made elsewhere.
fn submit_identity(body: &[u8], challenges: &ChallengeStore, spool_dir: &Path) -> RouteResponse {
    let req: IdentityRequest = match serde_json::from_slice(body) {
        Ok(req) => req,
        Err(_) => return bad_request("invalid request body"),
    };

    let Ok(pubkey_bytes) = HEXLOWER.decode(req.pubkey.as_bytes()) else {
        return bad_request("invalid pubkey encoding");
    };
    let Ok(sig_bytes) = HEXLOWER.decode(req.sig.as_bytes()) else {
        return bad_request("invalid signature encoding");
    };
    let Ok(pubkey_arr): Result<[u8; 32], _> = pubkey_bytes.try_into() else {
        return bad_request("invalid pubkey length");
    };
    let Ok(sig_arr): Result<[u8; 64], _> = sig_bytes.try_into() else {
        return bad_request("invalid signature length");
    };
    let Ok(verifying_key) = VerifyingKey::from_bytes(&pubkey_arr) else {
        return bad_request("invalid pubkey");
    };
    let signature = Signature::from_bytes(&sig_arr);

    // Reject a bad wrap target before the challenge is consumed. Missing
    // recipient is not an error: authentication alone is not membership.
    if let Err(err) =
        crate::guildspace::decide(spool_dir, &req.pubkey, req.wrap_recipient.as_deref())
    {
        return bad_request(&err);
    }

    let Ok(challenge_bytes) = HEXLOWER.decode(req.challenge.as_bytes()) else {
        return bad_request("invalid challenge encoding");
    };

    // Peek at the challenge: known and unexpired. Only consumed once the
    // signature also checks out, so a bad signature doesn't burn a nonce the
    // legitimate holder might retry.
    {
        let store = challenges.lock().expect("challenge store poisoned");
        match store.get(&req.challenge) {
            Some(issued_at) if issued_at.elapsed() < CHALLENGE_TTL => {}
            _ => return bad_request("unknown or expired challenge"),
        }
    }

    if verifying_key.verify(&challenge_bytes, &signature).is_err() {
        return bad_request("invalid signature");
    }

    // Consume the challenge (single-use) now that the submission is valid.
    let mut store = challenges.lock().expect("challenge store poisoned");
    if store.remove(&req.challenge).is_none() {
        // Raced with another consumer (or it expired between the peek and
        // here) — reject rather than double-spool.
        return bad_request("unknown or expired challenge");
    }
    drop(store);

    if let Err(err) = std::fs::create_dir_all(spool_dir) {
        tracing::error!(%err, "failed to create spool dir");
        return RouteResponse::json(500, r#"{"error":"spool unavailable"}"#);
    }

    let record = IdentityRecord {
        pubkey: &req.pubkey,
        sig: &req.sig,
        challenge: &req.challenge,
        label: &req.label,
    };
    let mut record_value = serde_json::to_value(&record).expect("record serializes");

    let dest = spool_dir.join(format!("{}.json", req.pubkey));
    if let Err(err) = std::fs::write(
        &dest,
        serde_json::to_string(&record).expect("record serializes"),
    ) {
        tracing::error!(%err, path = %dest.display(), "failed to write identity spool entry");
        return RouteResponse::json(500, r#"{"error":"spool write failed"}"#);
    }

    match crate::guildspace::note_login(spool_dir, &req.pubkey, req.wrap_recipient.as_deref()) {
        Ok(Some(keyspace_id)) => {
            record_value["guildspace"] = serde_json::Value::String(keyspace_id);
            record_value["guildspace_profile"] = serde_json::json!("access-node");
        }
        Ok(None) => {}
        Err(err) => {
            tracing::error!(%err, "access-node wrap-login failed after identity spool");
            return RouteResponse::json(500, r#"{"error":"guildspace spool failed"}"#);
        }
    }

    RouteResponse::json(
        200,
        serde_json::to_string(&record_value).expect("record serializes"),
    )
}

/// `POST /api/name-claim` — validate a signed claim to a flat `.mesh` name and,
/// on success, spool it for meshd's name-claim sweep (bead mjolnir-mesh-lex).
///
/// Mirrors [`submit_identity`] but binds the signature to the claim, not just
/// the nonce: the client signs [`name_claim_signing_message`]. The server holds
/// no key — it only verifies. The name must arrive already normalized to a
/// single lowercase DNS label (so client and server sign identical bytes) and
/// must not be a reserved well-known name. Authority over the name is the KEY,
/// arbitrated downstream (leased, first-writer-wins per key, reclaimable after
/// lapse — bead p43); this endpoint only authenticates the request.
fn submit_name_claim(body: &[u8], challenges: &ChallengeStore, spool_dir: &Path) -> RouteResponse {
    let req: NameClaimRequest = match serde_json::from_slice(body) {
        Ok(req) => req,
        Err(_) => return bad_request("invalid request body"),
    };

    // Name must be a valid, single-label DNS name and not reserved. Require it
    // to be *already* normalized: the signed message contains `req.name`
    // verbatim, so silently normalizing here would verify a signature over
    // bytes the client never signed.
    match mjolnir_mesh::normalize_device_host(&req.name) {
        Ok(normalized) if normalized == req.name => {}
        _ => return bad_request("invalid name"),
    }
    if mjolnir_mesh::is_reserved_service_name(&req.name) {
        return bad_request("reserved name");
    }

    // Reject a bad marker before the signature check or the spool write, so a
    // typo cannot burn the nonce or replace a live lease.
    let app = match &req.app {
        Some(app) => match validate_app_marker(app.v, app.path.as_deref()) {
            Ok(marker) => Some(marker),
            Err(err) => return bad_request(err.as_str()),
        },
        None => None,
    };

    let Ok(pubkey_bytes) = HEXLOWER.decode(req.pubkey.as_bytes()) else {
        return bad_request("invalid pubkey encoding");
    };
    let Ok(sig_bytes) = HEXLOWER.decode(req.sig.as_bytes()) else {
        return bad_request("invalid signature encoding");
    };
    let Ok(pubkey_arr): Result<[u8; 32], _> = pubkey_bytes.try_into() else {
        return bad_request("invalid pubkey length");
    };
    let Ok(sig_arr): Result<[u8; 64], _> = sig_bytes.try_into() else {
        return bad_request("invalid signature length");
    };
    let Ok(verifying_key) = VerifyingKey::from_bytes(&pubkey_arr) else {
        return bad_request("invalid pubkey");
    };
    let signature = Signature::from_bytes(&sig_arr);

    let port = req.port.unwrap_or(0);
    let signed_message = name_claim_signing_message(&req.challenge, &req.name, port);

    // Peek at the challenge (known + unexpired) before verifying, so a bad
    // signature doesn't burn a nonce the legitimate holder might retry —
    // identical discipline to `submit_identity`.
    {
        let store = challenges.lock().expect("challenge store poisoned");
        match store.get(&req.challenge) {
            Some(issued_at) if issued_at.elapsed() < CHALLENGE_TTL => {}
            _ => return bad_request("unknown or expired challenge"),
        }
    }

    if verifying_key.verify(&signed_message, &signature).is_err() {
        return bad_request("invalid signature");
    }

    // Consume the challenge (single-use) now that the claim is valid.
    let mut store = challenges.lock().expect("challenge store poisoned");
    if store.remove(&req.challenge).is_none() {
        return bad_request("unknown or expired challenge");
    }
    drop(store);

    let name_spool = spool_dir.join(NAME_SPOOL_SUBDIR);
    if let Err(err) = std::fs::create_dir_all(&name_spool) {
        tracing::error!(%err, "failed to create name spool dir");
        return RouteResponse::json(500, r#"{"error":"spool unavailable"}"#);
    }

    let record = NameClaimRecord {
        pubkey: &req.pubkey,
        sig: &req.sig,
        challenge: &req.challenge,
        name: &req.name,
        port,
        ip: req.ip,
        scheme: &req.scheme,
        app,
    };
    let record_json = serde_json::to_string(&record).expect("record serializes");

    // Keyed by pubkey: one pending claim per key (the one-name-per-key rule is
    // enforced authoritatively at ingest; this just keeps a key's latest claim
    // from piling up spool files).
    let dest = name_spool.join(format!("{}.json", req.pubkey));
    if let Err(err) = std::fs::write(&dest, &record_json) {
        tracing::error!(%err, path = %dest.display(), "failed to write name-claim spool entry");
        return RouteResponse::json(500, r#"{"error":"spool write failed"}"#);
    }

    RouteResponse::json(200, record_json)
}

const IROH_DIAL_SPOOL_SUBDIR: &str = "iroh-dial";

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct IrohDialRequest {
    pubkey: String,
    sig: String,
    challenge: String,
    port: u16,
    ip: Ipv4Addr,
    signed_at_ms: u64,
}

/// `POST /api/iroh-dial` — a client publishes the UDP socket its iroh endpoint
/// is bound on. The signed IP must be this TCP connection's peer address.
/// A relay URL is not a field of this request; unknown fields are rejected.
fn submit_iroh_dial(
    body: &[u8],
    challenges: &ChallengeStore,
    spool_dir: &Path,
    directory_file: &Path,
    client_ip: Option<IpAddr>,
) -> RouteResponse {
    let req: IrohDialRequest = match serde_json::from_slice(body) {
        Ok(req) => req,
        Err(_) => return bad_request("invalid request body"),
    };
    let Some(IpAddr::V4(peer)) = client_ip else {
        return bad_request("no client address");
    };
    if req.ip != peer {
        return bad_request("address does not match the client");
    }
    let entry = IrohDialEntry {
        endpoint_id: req.pubkey,
        ip: req.ip,
        port: req.port,
        signed_at_ms: req.signed_at_ms,
        sig: req.sig,
        challenge: req.challenge,
    };
    let now = unix_now_ms();
    if let Err(err) = validate_iroh_dial(&entry, now) {
        return bad_request(err.as_str());
    }
    {
        let store = challenges.lock().expect("challenge store poisoned");
        match store.get(&entry.challenge) {
            Some(issued_at) if issued_at.elapsed() < CHALLENGE_TTL => {}
            _ => return bad_request("unknown or expired challenge"),
        }
    }
    let projection = directory_file.with_file_name(mjolnir_mesh::PROJECTION_FILE);
    if let Ok(bytes) = std::fs::read(&projection)
        && iroh_dial_source_at_cap(&bytes, entry.ip, &entry.endpoint_id, now)
    {
        return bad_request(mjolnir_mesh::DialError::Cap.as_str());
    }
    {
        let mut store = challenges.lock().expect("challenge store poisoned");
        if store.remove(&entry.challenge).is_none() {
            return bad_request("unknown or expired challenge");
        }
    }

    let spool = spool_dir.join(IROH_DIAL_SPOOL_SUBDIR);
    if let Err(err) = std::fs::create_dir_all(&spool) {
        tracing::error!(%err, "failed to create iroh dial spool dir");
        return RouteResponse::json(500, r#"{"error":"spool unavailable"}"#);
    }
    let record_json = serde_json::to_string(&entry).expect("dial record serializes");
    let dest = spool.join(format!("{}.json", entry.endpoint_id));
    if let Err(err) = std::fs::write(&dest, &record_json) {
        tracing::error!(%err, path = %dest.display(), "failed to write iroh dial spool entry");
        return RouteResponse::json(500, r#"{"error":"spool write failed"}"#);
    }
    RouteResponse::json(200, record_json)
}

/// `GET /api/iroh/<endpoint-id>` — one dial hint. The bare collection is not served.
fn lookup_iroh_dial(directory_file: &Path, endpoint_id: &str) -> RouteResponse {
    if endpoint_id.len() != 64 || endpoint_id.contains('/') {
        return RouteResponse::json(404, r#"{"error":"not found"}"#);
    }
    let path = directory_file.with_file_name(mjolnir_mesh::PROJECTION_FILE);
    let Ok(bytes) = std::fs::read(&path) else {
        return RouteResponse::json(404, r#"{"error":"not found"}"#);
    };
    match lookup_iroh_dial_json(&bytes, endpoint_id, unix_now_ms()) {
        Some(body) => RouteResponse::json(200, body),
        None => RouteResponse::json(404, r#"{"error":"not found"}"#),
    }
}

/// Subdirectory of the identity spool that holds coordinate-stamp submissions
/// (bead mjolnir-mesh-6hn.5). Sibling of `names/`: meshd's identity sweep is
/// non-recursive, so `coordinates/` is invisible to it. The coordinate sweep
/// (a separate meshd stage) reads `spool_dir/coordinates/*.json`.
const COORDINATE_SPOOL_SUBDIR: &str = "coordinates";

/// Domain-separation prefix for a coordinate stamp. Distinct from identity
/// (raw nonce) and name-claim so a captured signature cannot be replayed as
/// a pin on the map. Client and server must sign/verify identical bytes
/// ([`coordinate_stamp_signing_message`]).
const COORDINATE_STAMP_DOMAIN: &str = "mjolnir-coordinate-stamp:v1";

#[derive(Debug, Deserialize)]
struct CoordinateStampRequest {
    pubkey: String,
    sig: String,
    challenge: String,
    node_id: String,
    /// WGS84 latitude in degrees. Missing/null → reject (do not write).
    lat: Option<f64>,
    /// WGS84 longitude in degrees. Missing/null → reject (do not write).
    lon: Option<f64>,
    /// Altitude in metres above the WGS84 ellipsoid, when the phone has one.
    #[serde(default)]
    alt: Option<f64>,
    /// Author's Unix time in seconds (phone wall clock). Required: LWW is on
    /// this field, not ingest time.
    stamped_at: Option<u64>,
}

/// What meshd's coordinate-stamp sweep ingests. Integers match
/// [`mjolnir_mesh::CoordinateStamp`] so meshd can apply without re-converting
/// floats. Gossip does not re-verify the signature (untrusted-but-attributed);
/// hello already did.
#[derive(Debug, Serialize)]
struct CoordinateStampRecord<'a> {
    node_id: &'a str,
    lat_e7: i32,
    lon_e7: i32,
    #[serde(skip_serializing_if = "Option::is_none")]
    alt_mm: Option<i32>,
    stamped_at_unix: u64,
    stamper: &'a str,
    pubkey: &'a str,
    sig: &'a str,
    challenge: &'a str,
}

/// Exact bytes a coordinate stamp signs: domain, challenge, subject node,
/// lat/lon in microdegrees, optional altitude millimetres (empty if none),
/// and the author's unix time — newline-separated. Conversion to e7 happens
/// before this is built so client and server agree on integers, not JSON
/// floats.
fn coordinate_stamp_signing_message(
    challenge_hex: &str,
    node_id: &str,
    lat_e7: i32,
    lon_e7: i32,
    alt_mm: Option<i32>,
    stamped_at: u64,
) -> Vec<u8> {
    let alt = alt_mm.map(|m| m.to_string()).unwrap_or_default();
    format!(
        "{COORDINATE_STAMP_DOMAIN}\n{challenge_hex}\n{node_id}\n{lat_e7}\n{lon_e7}\n{alt}\n{stamped_at}"
    )
    .into_bytes()
}

fn wgs84_in_range(lat: f64, lon: f64) -> bool {
    lat.is_finite()
        && lon.is_finite()
        && (-90.0..=90.0).contains(&lat)
        && (-180.0..=180.0).contains(&lon)
}

/// True when `node_id` is this node's directory self or a listed neighbor.
/// Empty / unreadable / `node: null` directories know nobody.
fn directory_knows_node(cache: &DirectoryCache, directory_file: &Path, node_id: &str) -> bool {
    if node_id.is_empty() {
        return false;
    }
    let body = cache.read(directory_file);
    let Ok(value) = serde_json::from_str::<serde_json::Value>(&body) else {
        return false;
    };
    if value
        .get("node")
        .and_then(|n| n.get("node_id"))
        .and_then(|s| s.as_str())
        == Some(node_id)
    {
        return true;
    }
    value
        .get("neighbors")
        .and_then(|n| n.as_array())
        .into_iter()
        .flatten()
        .any(|n| n.get("node_id").and_then(|s| s.as_str()) == Some(node_id))
}

/// `POST /api/coordinate-stamp` — validate a signed last-known coordinate
/// for a directory node and spool it for meshd (bead mjolnir-mesh-6hn.5).
///
/// Mirrors [`submit_name_claim`]: challenge-response, domain-separated
/// message, hello holds no key. Rejects missing node_id, unknown node (not
/// in directory self+neighbors), missing lat/lon, out-of-range WGS84, or a
/// bad signature — and writes nothing in those cases.
fn submit_coordinate_stamp(
    body: &[u8],
    challenges: &ChallengeStore,
    spool_dir: &Path,
    directory_cache: &DirectoryCache,
    directory_file: &Path,
) -> RouteResponse {
    let req: CoordinateStampRequest = match serde_json::from_slice(body) {
        Ok(req) => req,
        Err(_) => return bad_request("invalid request body"),
    };

    let node_id = req.node_id.trim();
    if node_id.is_empty() {
        return bad_request("missing node_id");
    }
    let (Some(lat), Some(lon)) = (req.lat, req.lon) else {
        return bad_request("missing lat/lon");
    };
    if !wgs84_in_range(lat, lon) {
        return bad_request("invalid lat/lon");
    }
    let Some(stamped_at) = req.stamped_at else {
        return bad_request("missing stamped_at");
    };

    let Some(lat_e7) = mjolnir_mesh::degrees_to_e7(lat) else {
        return bad_request("invalid lat/lon");
    };
    let Some(lon_e7) = mjolnir_mesh::degrees_to_e7(lon) else {
        return bad_request("invalid lat/lon");
    };
    let alt_mm = match req.alt {
        None => None,
        Some(alt) => match mjolnir_mesh::metres_to_mm(alt) {
            Some(mm) => Some(mm),
            None => return bad_request("invalid alt"),
        },
    };

    if !directory_knows_node(directory_cache, directory_file, node_id) {
        return bad_request("unknown node");
    }

    let Ok(pubkey_bytes) = HEXLOWER.decode(req.pubkey.as_bytes()) else {
        return bad_request("invalid pubkey encoding");
    };
    let Ok(sig_bytes) = HEXLOWER.decode(req.sig.as_bytes()) else {
        return bad_request("invalid signature encoding");
    };
    let Ok(pubkey_arr): Result<[u8; 32], _> = pubkey_bytes.try_into() else {
        return bad_request("invalid pubkey length");
    };
    let Ok(sig_arr): Result<[u8; 64], _> = sig_bytes.try_into() else {
        return bad_request("invalid signature length");
    };
    let Ok(verifying_key) = VerifyingKey::from_bytes(&pubkey_arr) else {
        return bad_request("invalid pubkey");
    };
    let signature = Signature::from_bytes(&sig_arr);

    let signed_message = coordinate_stamp_signing_message(
        &req.challenge,
        node_id,
        lat_e7,
        lon_e7,
        alt_mm,
        stamped_at,
    );

    {
        let store = challenges.lock().expect("challenge store poisoned");
        match store.get(&req.challenge) {
            Some(issued_at) if issued_at.elapsed() < CHALLENGE_TTL => {}
            _ => return bad_request("unknown or expired challenge"),
        }
    }

    if verifying_key.verify(&signed_message, &signature).is_err() {
        return bad_request("invalid signature");
    }

    let mut store = challenges.lock().expect("challenge store poisoned");
    if store.remove(&req.challenge).is_none() {
        return bad_request("unknown or expired challenge");
    }
    drop(store);

    let coord_spool = spool_dir.join(COORDINATE_SPOOL_SUBDIR);
    if let Err(err) = std::fs::create_dir_all(&coord_spool) {
        tracing::error!(%err, "failed to create coordinate spool dir");
        return RouteResponse::json(500, r#"{"error":"spool unavailable"}"#);
    }

    let record = CoordinateStampRecord {
        node_id,
        lat_e7,
        lon_e7,
        alt_mm,
        stamped_at_unix: stamped_at,
        stamper: &req.pubkey,
        pubkey: &req.pubkey,
        sig: &req.sig,
        challenge: &req.challenge,
    };
    let record_json = serde_json::to_string(&record).expect("record serializes");

    // One pending stamp per stamper (latest write wins if they stamp twice
    // before meshd sweeps).
    let dest = coord_spool.join(format!("{}.json", req.pubkey));
    if let Err(err) = std::fs::write(&dest, &record_json) {
        tracing::error!(%err, path = %dest.display(), "failed to write coordinate spool entry");
        return RouteResponse::json(500, r#"{"error":"spool write failed"}"#);
    }

    RouteResponse::json(200, record_json)
}

/// Route a `(method, path)` pair to a response. `static_root` is the optional
/// on-disk override of the embedded bundle (`--static-root`, dev only).
/// `body` is the raw request body (only consulted for `POST` handlers).
/// `challenges` and `spool_dir` are the S4 identity-ceremony seams.
/// `directory_cache` and `directory_file` are the S3 read-only mesh-state
/// seams. `releases` and `client_ip` retain compatibility with the former
/// per-client portal pass-through.
#[allow(clippy::too_many_arguments)]
pub fn route(
    method: &str,
    path: &str,
    static_root: Option<&Path>,
    body: &[u8],
    challenges: &ChallengeStore,
    spool_dir: &Path,
    directory_cache: &DirectoryCache,
    directory_file: &Path,
    radio_cache: &RadioCache,
    radio_file: &Path,
    releases: &PortalReleases,
    client_ip: Option<IpAddr>,
) -> RouteResponse {
    let needs_internet_state =
        method == "GET" && (path == "/api/captive-portal" || Probe::for_path(path).is_some());
    route_with_internet_state(
        method,
        path,
        static_root,
        body,
        challenges,
        spool_dir,
        directory_cache,
        directory_file,
        radio_cache,
        radio_file,
        releases,
        client_ip,
        !needs_internet_state || portal::internet_available(),
    )
}

#[allow(clippy::too_many_arguments)]
fn route_with_internet_state(
    method: &str,
    path: &str,
    static_root: Option<&Path>,
    body: &[u8],
    challenges: &ChallengeStore,
    spool_dir: &Path,
    directory_cache: &DirectoryCache,
    directory_file: &Path,
    radio_cache: &RadioCache,
    radio_file: &Path,
    releases: &PortalReleases,
    client_ip: Option<IpAddr>,
    internet_available: bool,
) -> RouteResponse {
    // Client-OS connectivity probes (bead a0u). Checked BEFORE the route table
    // so a probe path can never be shadowed by the SPA static fallback, which
    // would answer with the bundle's index.html and leave the OS guessing.
    if method == "GET"
        && let Some(probe) = Probe::for_path(path)
    {
        return probe_response(probe, internet_available);
    }

    let mut resp = match (method, path) {
        ("GET", "/api/health") => health(),

        // RFC 8908 CAPPORT API (mjolnir-mesh-5eo): the standards-track banner.
        // `captive` reflects whether this router currently has internet routing.
        ("GET", "/api/captive-portal") => captive_portal(internet_available),

        // Pass-through: the escape hatch that keeps this from being a walled
        // garden (bead a0u). Idempotent, and deliberately unauthenticated —
        // opting OUT of a greeting must never itself require an identity.
        ("POST", "/api/portal/pass") => portal_pass(releases, client_ip),

        // --- S3 (mjolnir-mesh-11l): read-only mesh state ---------------
        ("GET", "/api/directory") => directory(directory_cache, directory_file),
        ("GET", "/api/node") => node(directory_cache, directory_file),
        ("GET", "/api/apps") => apps(),

        // --- radio telemetry (mjolnir-mesh-ng9): live mesh-topology view --
        ("GET", "/api/radio") => radio(radio_cache, radio_file),

        // --- S4 (mjolnir-mesh-5zn): identity ceremony -------------------
        ("GET", "/api/challenge") => issue_challenge(challenges),
        ("POST", "/api/identity") => submit_identity(body, challenges, spool_dir),
        ("POST", "/api/name-claim") => submit_name_claim(body, challenges, spool_dir),
        ("POST", "/api/iroh-dial") => {
            submit_iroh_dial(body, challenges, spool_dir, directory_file, client_ip)
        }
        ("GET", "/api/iroh") | ("GET", "/api/iroh/") => {
            RouteResponse::json(404, r#"{"error":"not found"}"#)
        }
        ("GET", p) if p.starts_with("/api/iroh/") => {
            lookup_iroh_dial(directory_file, &p["/api/iroh/".len()..])
        }
        ("POST", "/api/coordinate-stamp") => {
            submit_coordinate_stamp(body, challenges, spool_dir, directory_cache, directory_file)
        }

        // Owner claim. hello relays. It does not see the card secret.
        // Lightning Admin is the client (mjolnir-mesh-bf7.1).
        ("POST", "/api/owner-claim") => owner_claim(body),

        ("GET", _) => {
            let mut page = serve_static(path, static_root);
            // Application HTML only. Probe paths returned above, so this never
            // tags PORTAL_HTML or OS success bodies.
            if page.content_type.starts_with("text/html") {
                page.frame_ancestors_self = true;
            }
            page
        }
        _ => RouteResponse {
            status: 404,
            content_type: "text/plain",
            body: b"not found".to_vec(),
            cors: false,
            frame_ancestors_self: false,
        },
    };

    // Every `GET /api/*` read is aggregated cross-origin by the browser
    // topology view (bead ng9), so it must carry `Access-Control-Allow-Origin`.
    // Static assets and same-origin POSTs don't need it.
    if method == "GET" && path.starts_with("/api/") {
        resp.cors = true;
    }
    resp
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::portal::new_portal_releases;
    use ed25519_dalek::{Signer, SigningKey};

    /// Empty challenge store + throwaway spool dir, for tests that don't
    /// exercise the identity ceremony.
    fn no_state() -> (ChallengeStore, tempfile::TempDir) {
        (new_challenge_store(), tempfile::tempdir().unwrap())
    }

    /// Fresh directory cache + a path to a (not-yet-existing) directory file
    /// under a throwaway dir, for tests that don't exercise S3 endpoints.
    fn no_directory() -> (DirectoryCache, tempfile::TempDir) {
        (DirectoryCache::new(), tempfile::tempdir().unwrap())
    }

    fn test_keypair() -> SigningKey {
        let mut seed = [0u8; 32];
        rand::rng().fill_bytes(&mut seed);
        SigningKey::from_bytes(&seed)
    }

    #[test]
    fn health_returns_ok_json() {
        let (challenges, spool) = no_state();
        let resp = route(
            "GET",
            "/api/health",
            None,
            b"",
            &challenges,
            spool.path(),
            &DirectoryCache::new(),
            Path::new("/nonexistent"),
            &RadioCache::new(),
            Path::new("/nonexistent"),
            &new_portal_releases(),
            None,
        );
        assert_eq!(resp.status, 200);
        assert_eq!(resp.content_type, "application/json");
        assert_eq!(resp.body, br#"{"status":"ok"}"#.to_vec());
    }

    #[test]
    fn root_serves_embedded_index() {
        let (challenges, spool) = no_state();
        let resp = route(
            "GET",
            "/",
            None,
            b"",
            &challenges,
            spool.path(),
            &DirectoryCache::new(),
            Path::new("/nonexistent"),
            &RadioCache::new(),
            Path::new("/nonexistent"),
            &new_portal_releases(),
            None,
        );
        assert_eq!(resp.status, 200);
        assert_eq!(resp.content_type, "text/html; charset=utf-8");
        // Assert the SPA shell, not specific copy — the embedded index is the
        // placeholder in a plain build and the SvelteKit shell after build:embed.
        let body = String::from_utf8(resp.body).unwrap().to_lowercase();
        assert!(body.contains("<!doctype html") || body.contains("<html"));
    }

    #[test]
    fn unknown_path_falls_back_to_index_spa_style() {
        let (challenges, spool) = no_state();
        let resp = route(
            "GET",
            "/some/client/route",
            None,
            b"",
            &challenges,
            spool.path(),
            &DirectoryCache::new(),
            Path::new("/nonexistent"),
            &RadioCache::new(),
            Path::new("/nonexistent"),
            &new_portal_releases(),
            None,
        );
        assert_eq!(resp.status, 200);
        assert_eq!(resp.content_type, "text/html; charset=utf-8");
        let body = String::from_utf8(resp.body).unwrap().to_lowercase();
        assert!(body.contains("<!doctype html") || body.contains("<html"));
    }

    #[test]
    fn assets_get_correct_mime_not_html() {
        // Regression: a .js ES module served as text/html is refused by browsers
        // (blank page). serve_static must set Content-Type by extension.
        assert_eq!(
            content_type_for("/_app/immutable/entry/start.abc.js"),
            "text/javascript; charset=utf-8"
        );
        assert_eq!(
            content_type_for("/_app/immutable/assets/0.abc.css"),
            "text/css; charset=utf-8"
        );
        assert_eq!(content_type_for("favicon.svg"), "image/svg+xml");
        assert_eq!(content_type_for("index.html"), "text/html; charset=utf-8");
        assert_eq!(content_type_for("robots.txt"), "text/plain; charset=utf-8");
        assert_eq!(
            content_type_for("manifest.webmanifest"),
            "application/manifest+json"
        );
        assert_eq!(
            content_type_for("service-worker.js"),
            "text/javascript; charset=utf-8"
        );
        assert_eq!(content_type_for("icons/icon-192.png"), "image/png");
    }

    #[test]
    fn front_desk_worker_and_manifest_are_revalidated() {
        assert_eq!(cache_control_for("/service-worker.js"), Some("no-cache"));
        assert_eq!(
            cache_control_for("/service-worker.js?v=1"),
            Some("no-cache")
        );
        assert_eq!(cache_control_for("/manifest.webmanifest"), Some("no-cache"));
        assert_eq!(cache_control_for("/"), None);
        assert_eq!(
            cache_control_for("/_app/immutable/entry/start.abc.js"),
            None
        );
        assert_eq!(cache_control_for("/api/directory"), None);
    }

    #[test]
    fn unknown_method_is_not_found() {
        let (challenges, spool) = no_state();
        let resp = route(
            "DELETE",
            "/api/health",
            None,
            b"",
            &challenges,
            spool.path(),
            &DirectoryCache::new(),
            Path::new("/nonexistent"),
            &RadioCache::new(),
            Path::new("/nonexistent"),
            &new_portal_releases(),
            None,
        );
        assert_eq!(resp.status, 404);
    }

    #[test]
    fn static_root_override_reads_from_disk() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("index.html"), "<html>dev override</html>").unwrap();
        let (challenges, spool) = no_state();
        let resp = route(
            "GET",
            "/",
            Some(dir.path()),
            b"",
            &challenges,
            spool.path(),
            &DirectoryCache::new(),
            Path::new("/nonexistent"),
            &RadioCache::new(),
            Path::new("/nonexistent"),
            &new_portal_releases(),
            None,
        );
        assert_eq!(resp.status, 200);
        let body = String::from_utf8(resp.body).unwrap();
        assert!(body.contains("dev override"));
    }

    #[test]
    fn challenge_then_valid_signature_spools_and_consumes_nonce() {
        let (challenges, spool) = no_state();
        let signing_key = test_keypair();
        let pubkey_hex = HEXLOWER.encode(signing_key.verifying_key().as_bytes());

        let challenge_resp = route(
            "GET",
            "/api/challenge",
            None,
            b"",
            &challenges,
            spool.path(),
            &DirectoryCache::new(),
            Path::new("/nonexistent"),
            &RadioCache::new(),
            Path::new("/nonexistent"),
            &new_portal_releases(),
            None,
        );
        assert_eq!(challenge_resp.status, 200);
        let challenge_json: serde_json::Value =
            serde_json::from_slice(&challenge_resp.body).unwrap();
        let challenge_hex = challenge_json["challenge"].as_str().unwrap().to_string();
        let challenge_bytes = HEXLOWER.decode(challenge_hex.as_bytes()).unwrap();

        let sig = signing_key.sign(&challenge_bytes);
        let sig_hex = HEXLOWER.encode(&sig.to_bytes());

        let body = format!(
            r#"{{"pubkey":"{pubkey_hex}","sig":"{sig_hex}","challenge":"{challenge_hex}"}}"#
        );
        let resp = route(
            "POST",
            "/api/identity",
            None,
            body.as_bytes(),
            &challenges,
            spool.path(),
            &DirectoryCache::new(),
            Path::new("/nonexistent"),
            &RadioCache::new(),
            Path::new("/nonexistent"),
            &new_portal_releases(),
            None,
        );
        assert_eq!(resp.status, 200);
        let body_json: serde_json::Value = serde_json::from_slice(&resp.body).unwrap();
        assert!(body_json.get("guildspace").is_none());
        assert!(!spool.path().join("guildspace").exists());

        let spooled_path = spool.path().join(format!("{pubkey_hex}.json"));
        assert!(
            spooled_path.exists(),
            "expected spooled record at {spooled_path:?}"
        );

        // Single-use: the same challenge must now be rejected.
        let replay = route(
            "POST",
            "/api/identity",
            None,
            body.as_bytes(),
            &challenges,
            spool.path(),
            &DirectoryCache::new(),
            Path::new("/nonexistent"),
            &RadioCache::new(),
            Path::new("/nonexistent"),
            &new_portal_releases(),
            None,
        );
        assert_eq!(replay.status, 400);
    }

    #[test]
    fn identikey_login_asks_for_an_access_node_wrap_and_portal_pass_does_not() {
        let (challenges, spool) = no_state();
        let keyspace = "33".repeat(32);
        std::fs::write(
            spool.path().join("access-node-keyspace"),
            format!("{keyspace}\naccess-node\n"),
        )
        .unwrap();
        let signing_key = test_keypair();
        let pubkey_hex = HEXLOWER.encode(signing_key.verifying_key().as_bytes());
        let recipient = "22".repeat(32);

        let challenge_resp = route(
            "GET",
            "/api/challenge",
            None,
            b"",
            &challenges,
            spool.path(),
            &DirectoryCache::new(),
            Path::new("/nonexistent"),
            &RadioCache::new(),
            Path::new("/nonexistent"),
            &new_portal_releases(),
            None,
        );
        let challenge_json: serde_json::Value =
            serde_json::from_slice(&challenge_resp.body).unwrap();
        let challenge_hex = challenge_json["challenge"].as_str().unwrap();
        let challenge_bytes = HEXLOWER.decode(challenge_hex.as_bytes()).unwrap();
        let sig_hex = HEXLOWER.encode(&signing_key.sign(&challenge_bytes).to_bytes());
        let body = format!(
            r#"{{"pubkey":"{pubkey_hex}","sig":"{sig_hex}","challenge":"{challenge_hex}","wrap_recipient":"{recipient}"}}"#
        );
        let resp = route(
            "POST",
            "/api/identity",
            None,
            body.as_bytes(),
            &challenges,
            spool.path(),
            &DirectoryCache::new(),
            Path::new("/nonexistent"),
            &RadioCache::new(),
            Path::new("/nonexistent"),
            &new_portal_releases(),
            None,
        );
        assert_eq!(resp.status, 200);
        let logged: serde_json::Value = serde_json::from_slice(&resp.body).unwrap();
        assert_eq!(logged["guildspace"], keyspace);
        assert_eq!(logged["guildspace_profile"], "access-node");
        let wrap: serde_json::Value = serde_json::from_slice(
            &std::fs::read(
                spool
                    .path()
                    .join("guildspace")
                    .join(format!("{pubkey_hex}.json")),
            )
            .unwrap(),
        )
        .unwrap();
        assert_eq!(wrap["kind"], "keyspace.join");
        assert_eq!(wrap["recipient"], recipient);
        assert!(wrap.get("ciphertext").is_none());

        let releases = new_portal_releases();
        let before = std::fs::read_dir(spool.path().join("guildspace"))
            .unwrap()
            .count();
        assert_eq!(
            route(
                "POST",
                "/api/portal/pass",
                None,
                b"",
                &challenges,
                spool.path(),
                &DirectoryCache::new(),
                Path::new("/nonexistent"),
                &RadioCache::new(),
                Path::new("/nonexistent"),
                &releases,
                Some("10.42.12.77".parse().unwrap()),
            )
            .status,
            200
        );
        assert_eq!(
            std::fs::read_dir(spool.path().join("guildspace"))
                .unwrap()
                .count(),
            before
        );
    }

    #[test]
    fn invalid_signature_is_rejected_and_spools_nothing() {
        let (challenges, spool) = no_state();
        let signing_key = test_keypair();
        let other_key = test_keypair();
        let pubkey_hex = HEXLOWER.encode(signing_key.verifying_key().as_bytes());

        let challenge_resp = route(
            "GET",
            "/api/challenge",
            None,
            b"",
            &challenges,
            spool.path(),
            &DirectoryCache::new(),
            Path::new("/nonexistent"),
            &RadioCache::new(),
            Path::new("/nonexistent"),
            &new_portal_releases(),
            None,
        );
        let challenge_json: serde_json::Value =
            serde_json::from_slice(&challenge_resp.body).unwrap();
        let challenge_hex = challenge_json["challenge"].as_str().unwrap().to_string();
        let challenge_bytes = HEXLOWER.decode(challenge_hex.as_bytes()).unwrap();

        // Sign with a *different* key than the claimed pubkey.
        let bad_sig = other_key.sign(&challenge_bytes);
        let sig_hex = HEXLOWER.encode(&bad_sig.to_bytes());

        let body = format!(
            r#"{{"pubkey":"{pubkey_hex}","sig":"{sig_hex}","challenge":"{challenge_hex}"}}"#
        );
        let resp = route(
            "POST",
            "/api/identity",
            None,
            body.as_bytes(),
            &challenges,
            spool.path(),
            &DirectoryCache::new(),
            Path::new("/nonexistent"),
            &RadioCache::new(),
            Path::new("/nonexistent"),
            &new_portal_releases(),
            None,
        );
        assert_eq!(resp.status, 400);
        assert!(
            std::fs::read_dir(spool.path()).unwrap().next().is_none(),
            "spool should be empty"
        );
    }

    #[test]
    fn reused_challenge_is_rejected_second_time() {
        let (challenges, spool) = no_state();
        let signing_key = test_keypair();
        let pubkey_hex = HEXLOWER.encode(signing_key.verifying_key().as_bytes());

        let challenge_resp = route(
            "GET",
            "/api/challenge",
            None,
            b"",
            &challenges,
            spool.path(),
            &DirectoryCache::new(),
            Path::new("/nonexistent"),
            &RadioCache::new(),
            Path::new("/nonexistent"),
            &new_portal_releases(),
            None,
        );
        let challenge_json: serde_json::Value =
            serde_json::from_slice(&challenge_resp.body).unwrap();
        let challenge_hex = challenge_json["challenge"].as_str().unwrap().to_string();
        let challenge_bytes = HEXLOWER.decode(challenge_hex.as_bytes()).unwrap();

        let sig = signing_key.sign(&challenge_bytes);
        let sig_hex = HEXLOWER.encode(&sig.to_bytes());
        let body = format!(
            r#"{{"pubkey":"{pubkey_hex}","sig":"{sig_hex}","challenge":"{challenge_hex}"}}"#
        );

        let first = route(
            "POST",
            "/api/identity",
            None,
            body.as_bytes(),
            &challenges,
            spool.path(),
            &DirectoryCache::new(),
            Path::new("/nonexistent"),
            &RadioCache::new(),
            Path::new("/nonexistent"),
            &new_portal_releases(),
            None,
        );
        assert_eq!(first.status, 200);

        let second = route(
            "POST",
            "/api/identity",
            None,
            body.as_bytes(),
            &challenges,
            spool.path(),
            &DirectoryCache::new(),
            Path::new("/nonexistent"),
            &RadioCache::new(),
            Path::new("/nonexistent"),
            &new_portal_releases(),
            None,
        );
        assert_eq!(second.status, 400);
    }

    #[test]
    fn unknown_challenge_is_rejected() {
        let (challenges, spool) = no_state();
        let signing_key = test_keypair();
        let pubkey_hex = HEXLOWER.encode(signing_key.verifying_key().as_bytes());
        let fake_challenge = "00".repeat(32);
        let fake_challenge_bytes = HEXLOWER.decode(fake_challenge.as_bytes()).unwrap();

        let sig = signing_key.sign(&fake_challenge_bytes);
        let sig_hex = HEXLOWER.encode(&sig.to_bytes());
        let body = format!(
            r#"{{"pubkey":"{pubkey_hex}","sig":"{sig_hex}","challenge":"{fake_challenge}"}}"#
        );

        let resp = route(
            "POST",
            "/api/identity",
            None,
            body.as_bytes(),
            &challenges,
            spool.path(),
            &DirectoryCache::new(),
            Path::new("/nonexistent"),
            &RadioCache::new(),
            Path::new("/nonexistent"),
            &new_portal_releases(),
            None,
        );
        assert_eq!(resp.status, 400);
        assert!(std::fs::read_dir(spool.path()).unwrap().next().is_none());
    }

    const SAMPLE_DIRECTORY: &str = r#"{
        "version": 1,
        "node": { "node_id": "n1", "subnet": "10.42.1.0/24", "backhaul_addr": "10.254.1.1" },
        "neighbors": [ { "node_id": "n2", "addrs": ["10.254.1.2"], "subnet": null } ],
        "identities": [ { "username": "alice", "display_name": "Alice" } ],
        "services": [ { "name": "grafana", "ip": "10.42.1.5", "port": 3000, "protocol": "http" } ]
    }"#;

    #[test]
    fn directory_endpoint_serves_file_contents() {
        let (challenges, spool) = no_state();
        let (cache, dir) = no_directory();
        let directory_path = dir.path().join("directory.json");
        std::fs::write(&directory_path, SAMPLE_DIRECTORY).unwrap();

        let resp = route(
            "GET",
            "/api/directory",
            None,
            b"",
            &challenges,
            spool.path(),
            &cache,
            &directory_path,
            &RadioCache::new(),
            Path::new("/nonexistent"),
            &new_portal_releases(),
            None,
        );
        assert_eq!(resp.status, 200);
        assert_eq!(resp.content_type, "application/json");
        let value: serde_json::Value = serde_json::from_slice(&resp.body).unwrap();
        assert_eq!(value["node"]["node_id"], "n1");
        assert_eq!(value["neighbors"][0]["node_id"], "n2");
        assert_eq!(value["identities"][0]["username"], "alice");
        assert_eq!(value["services"][0]["name"], "grafana");
    }

    #[test]
    fn directory_endpoint_returns_empty_directory_when_file_missing() {
        let (challenges, spool) = no_state();
        let (cache, dir) = no_directory();
        let missing_path = dir.path().join("does-not-exist.json");

        let resp = route(
            "GET",
            "/api/directory",
            None,
            b"",
            &challenges,
            spool.path(),
            &cache,
            &missing_path,
            &RadioCache::new(),
            Path::new("/nonexistent"),
            &new_portal_releases(),
            None,
        );
        assert_eq!(resp.status, 200);
        assert_eq!(
            resp.body,
            br#"{"version":1,"node":null,"neighbors":[],"identities":[],"services":[]}"#.to_vec()
        );
    }

    #[test]
    fn node_endpoint_extracts_node_section() {
        let (challenges, spool) = no_state();
        let (cache, dir) = no_directory();
        let directory_path = dir.path().join("directory.json");
        std::fs::write(&directory_path, SAMPLE_DIRECTORY).unwrap();

        let resp = route(
            "GET",
            "/api/node",
            None,
            b"",
            &challenges,
            spool.path(),
            &cache,
            &directory_path,
            &RadioCache::new(),
            Path::new("/nonexistent"),
            &new_portal_releases(),
            None,
        );
        assert_eq!(resp.status, 200);
        let value: serde_json::Value = serde_json::from_slice(&resp.body).unwrap();
        assert_eq!(value["node_id"], "n1");
        assert_eq!(value["backhaul_addr"], "10.254.1.1");
    }

    #[test]
    fn node_endpoint_includes_link_local_when_projected() {
        let (challenges, spool) = no_state();
        let (cache, dir) = no_directory();
        let directory_path = dir.path().join("directory.json");
        std::fs::write(
            &directory_path,
            r#"{
                "version": 1,
                "node": {
                    "node_id": "n1",
                    "subnet": "10.42.1.0/24",
                    "backhaul_addr": "10.254.1.1",
                    "link_local_lan": "fe80::aa",
                    "link_local_mesh": "fe80::bb",
                    "ula": "fd00::1"
                },
                "neighbors": [],
                "identities": [],
                "services": []
            }"#,
        )
        .unwrap();

        let resp = route(
            "GET",
            "/api/node",
            None,
            b"",
            &challenges,
            spool.path(),
            &cache,
            &directory_path,
            &RadioCache::new(),
            Path::new("/nonexistent"),
            &new_portal_releases(),
            None,
        );
        assert_eq!(resp.status, 200);
        let value: serde_json::Value = serde_json::from_slice(&resp.body).unwrap();
        assert_eq!(value["link_local_lan"], "fe80::aa");
        assert_eq!(value["link_local_mesh"], "fe80::bb");
        assert_eq!(value["ula"], "fd00::1");
        assert_eq!(value["backhaul_addr"], "10.254.1.1");
    }

    #[test]
    fn node_endpoint_returns_empty_object_when_node_missing() {
        let (challenges, spool) = no_state();
        let (cache, dir) = no_directory();
        let missing_path = dir.path().join("does-not-exist.json");

        let resp = route(
            "GET",
            "/api/node",
            None,
            b"",
            &challenges,
            spool.path(),
            &cache,
            &missing_path,
            &RadioCache::new(),
            Path::new("/nonexistent"),
            &new_portal_releases(),
            None,
        );
        assert_eq!(resp.status, 200);
        assert_eq!(resp.body, b"{}".to_vec());
    }

    const SAMPLE_RADIO: &str = r#"{
        "version": 1,
        "backhaul_addr": "10.254.12.214",
        "mesh_if": "phy1-mesh0",
        "mesh_mac": "82:af:ca:e7:ba:9d",
        "channel": 36,
        "freq_mhz": 5180,
        "collected_at_unix": 1751234567,
        "stations": [ { "mac": "82:af:ca:d9:85:af", "signal_dbm": -59, "expected_throughput_mbps": 887.703, "inactive_ms": 100 } ],
        "mpaths": [ { "dst": "82:af:ca:d9:85:af", "next_hop": "82:af:ca:d9:85:af", "metric": 14 } ]
    }"#;

    #[test]
    fn radio_endpoint_serves_file_contents() {
        let (challenges, spool) = no_state();
        let dir = tempfile::tempdir().unwrap();
        let radio_path = dir.path().join("radio.json");
        std::fs::write(&radio_path, SAMPLE_RADIO).unwrap();

        let resp = route(
            "GET",
            "/api/radio",
            None,
            b"",
            &challenges,
            spool.path(),
            &DirectoryCache::new(),
            Path::new("/nonexistent"),
            &RadioCache::new(),
            &radio_path,
            &new_portal_releases(),
            None,
        );
        assert_eq!(resp.status, 200);
        assert_eq!(resp.content_type, "application/json");
        let value: serde_json::Value = serde_json::from_slice(&resp.body).unwrap();
        assert_eq!(value["version"], 1);
        assert_eq!(value["mesh_if"], "phy1-mesh0");
        assert_eq!(value["stations"][0]["signal_dbm"], -59);
        assert_eq!(value["mpaths"][0]["metric"], 14);
    }

    #[test]
    fn radio_endpoint_returns_empty_radio_when_file_missing() {
        let (challenges, spool) = no_state();
        let dir = tempfile::tempdir().unwrap();
        let missing_path = dir.path().join("does-not-exist.json");

        let resp = route(
            "GET",
            "/api/radio",
            None,
            b"",
            &challenges,
            spool.path(),
            &DirectoryCache::new(),
            Path::new("/nonexistent"),
            &RadioCache::new(),
            &missing_path,
            &new_portal_releases(),
            None,
        );
        assert_eq!(resp.status, 200);
        // Empty-but-valid v1 radio doc.
        let value: serde_json::Value = serde_json::from_slice(&resp.body).unwrap();
        assert_eq!(value["version"], 1);
        assert!(value["mesh_if"].is_null());
        assert_eq!(value["stations"].as_array().unwrap().len(), 0);
        assert_eq!(value["mpaths"].as_array().unwrap().len(), 0);
    }

    /// Helper: route with throwaway state, returning the `RouteResponse`.
    fn route_for(method: &str, path: &str) -> RouteResponse {
        route_for_with_internet(method, path, true)
    }

    fn route_for_with_internet(
        method: &str,
        path: &str,
        internet_available: bool,
    ) -> RouteResponse {
        let (challenges, spool) = no_state();
        route_with_internet_state(
            method,
            path,
            None,
            b"",
            &challenges,
            spool.path(),
            &DirectoryCache::new(),
            Path::new("/nonexistent"),
            &RadioCache::new(),
            Path::new("/nonexistent"),
            &new_portal_releases(),
            None,
            internet_available,
        )
    }

    #[test]
    fn get_api_responses_carry_cors() {
        // Every GET /api/* read is aggregated cross-origin by the browser
        // topology view (ng9), so it must advertise CORS.
        assert!(route_for("GET", "/api/radio").cors);
        assert!(route_for("GET", "/api/directory").cors);
        assert!(route_for("GET", "/api/node").cors);
        assert!(route_for("GET", "/api/apps").cors);
        assert!(route_for("GET", "/api/health").cors);
        assert!(route_for("GET", "/api/challenge").cors);
        assert!(route_for("GET", "/api/captive-portal").cors);
    }

    #[test]
    fn spa_html_sets_frame_ancestors_self() {
        assert!(route_for("GET", "/").frame_ancestors_self);
        assert!(route_for("GET", "/assert").frame_ancestors_self);
        assert!(route_for("GET", "/index.html").frame_ancestors_self);
        assert!(!route_for("GET", "/api/health").frame_ancestors_self);
        assert!(!route_for("GET", "/api/apps").frame_ancestors_self);
        assert!(!route_for("GET", "/api/captive-portal").frame_ancestors_self);
        assert!(!route_for("POST", "/api/portal/pass").frame_ancestors_self);
    }

    #[test]
    fn captive_probes_never_set_frame_ancestors() {
        for path in [
            "/hotspot-detect.html",
            "/generate_204",
            "/connecttest.txt",
            "/ncsi.txt",
        ] {
            let online = route_for_with_internet("GET", path, true);
            assert!(
                !online.frame_ancestors_self,
                "{path} online probe must not carry frame-ancestors"
            );
            let offline = route_for_with_internet("GET", path, false);
            assert_eq!(offline.body, OFFLINE_PORTAL_HTML.as_bytes());
            assert!(
                !offline.frame_ancestors_self,
                "{path} PORTAL_HTML must not carry frame-ancestors"
            );
        }
    }

    #[test]
    fn apps_endpoint_serializes_the_memory_snapshot() {
        let resp = route_for("GET", "/api/apps");
        assert_eq!(resp.status, 200);
        assert_eq!(resp.content_type, "application/json");
        let body: serde_json::Value = serde_json::from_slice(&resp.body).unwrap();
        assert_eq!(body["version"], 1);
        assert!(body["apps"].is_array());
    }

    #[test]
    fn captive_portal_returns_rfc8908_body() {
        let resp = route_for("GET", "/api/captive-portal");
        assert_eq!(resp.status, 200);
        assert_eq!(resp.content_type, "application/captive+json");

        let value: serde_json::Value =
            serde_json::from_slice(&resp.body).expect("captive-portal body must be valid JSON");
        assert_eq!(value["captive"], serde_json::json!(false));
        assert_eq!(
            value["user-portal-url"],
            serde_json::json!("http://hello.mesh/")
        );
        assert_eq!(
            value["venue-info-url"],
            serde_json::json!("http://hello.mesh/")
        );
    }

    #[test]
    fn offline_mesh_reports_captive_and_serves_local_explanation() {
        let resp = route_for_with_internet("GET", "/api/captive-portal", false);
        let value: serde_json::Value = serde_json::from_slice(&resp.body).unwrap();
        assert_eq!(value["captive"], serde_json::json!(true));

        for path in ["/hotspot-detect.html", "/generate_204", "/connecttest.txt"] {
            let response = route_for_with_internet("GET", path, false);
            assert_eq!(response.status, 200);
            assert_eq!(response.content_type, "text/html; charset=utf-8");
            assert_eq!(response.body, OFFLINE_PORTAL_HTML.as_bytes());
            assert!(!response.frame_ancestors_self);
        }
    }

    /// Internet readiness does not depend on the legacy pass-through action.
    #[test]
    fn default_open_does_not_require_pass_through() {
        let (challenges, spool) = no_state();
        let releases = new_portal_releases();
        let client: IpAddr = "10.42.12.77".parse().unwrap();

        let call = |method: &str, path: &str| {
            route_with_internet_state(
                method,
                path,
                None,
                b"",
                &challenges,
                spool.path(),
                &DirectoryCache::new(),
                Path::new("/nonexistent"),
                &RadioCache::new(),
                Path::new("/nonexistent"),
                &releases,
                Some(client),
                true,
            )
        };

        // Before any action, the OS gets success and CAPPORT says open.
        let probe = call("GET", "/hotspot-detect.html");
        assert_eq!(probe.status, 200);
        assert_eq!(
            probe.body,
            b"<HTML><HEAD><TITLE>Success</TITLE></HEAD><BODY>Success</BODY></HTML>".to_vec()
        );
        assert_eq!(call("GET", "/generate_204").status, 204);
        let capport: serde_json::Value =
            serde_json::from_slice(&call("GET", "/api/captive-portal").body).unwrap();
        assert_eq!(capport["captive"], serde_json::json!(false));

        // Keep the old endpoint idempotent for a cached portal sheet, but it
        // no longer changes connectivity behavior.
        assert_eq!(call("POST", "/api/portal/pass").status, 200);

        // After the compatibility action, the same default-open contract holds.
        let probe = call("GET", "/hotspot-detect.html");
        assert_eq!(probe.status, 200);
        assert_eq!(
            probe.body,
            b"<HTML><HEAD><TITLE>Success</TITLE></HEAD><BODY>Success</BODY></HTML>".to_vec()
        );
        assert_eq!(call("GET", "/generate_204").status, 204);
        let capport: serde_json::Value =
            serde_json::from_slice(&call("GET", "/api/captive-portal").body).unwrap();
        assert_eq!(capport["captive"], serde_json::json!(false));
    }

    /// Probe paths must be matched before SPA fallback and return each OS's
    /// byte-exact open-network response.
    #[test]
    fn probe_paths_return_open_network_success() {
        for path in [
            "/hotspot-detect.html",
            "/generate_204",
            "/connecttest.txt",
            "/ncsi.txt",
            "/success.txt",
        ] {
            let response = route_for("GET", path);
            let probe = Probe::for_path(path).unwrap();
            let (status, content_type, body) = probe.success();
            assert_eq!(response.status, status, "wrong status for {path}");
            assert_eq!(
                response.content_type, content_type,
                "wrong content type for {path}"
            );
            assert_eq!(response.body, body, "wrong body for {path}");
        }
    }

    /// Release state from older clients cannot make a new client captive.
    #[test]
    fn release_state_does_not_change_default_open_behavior() {
        let (challenges, spool) = no_state();
        let releases = new_portal_releases();

        let call = |path: &str, ip: &str| {
            route_with_internet_state(
                "GET",
                path,
                None,
                b"",
                &challenges,
                spool.path(),
                &DirectoryCache::new(),
                Path::new("/nonexistent"),
                &RadioCache::new(),
                Path::new("/nonexistent"),
                &releases,
                Some(ip.parse().unwrap()),
                true,
            )
        };

        portal::release(&releases, "10.42.12.10".parse().unwrap());
        assert_eq!(call("/generate_204", "10.42.12.10").status, 204);
        assert_eq!(call("/generate_204", "10.42.12.11").status, 204);
    }

    #[test]
    fn non_api_and_post_do_not_carry_cors() {
        // Static assets are same-origin; POSTs aren't cross-origin reads.
        assert!(!route_for("GET", "/").cors);
        assert!(!route_for("GET", "/some/client/route").cors);
        assert!(!route_for("POST", "/api/identity").cors);
    }

    // --- name-claim ceremony (bead mjolnir-mesh-lex) ---------------------

    /// Fetch a fresh challenge from the shared store so a follow-up name-claim
    /// can consume it (the `route_for` helper makes a throwaway store per call).
    fn fresh_challenge(challenges: &ChallengeStore, spool: &Path) -> String {
        let resp = route(
            "GET",
            "/api/challenge",
            None,
            b"",
            challenges,
            spool,
            &DirectoryCache::new(),
            Path::new("/nonexistent"),
            &RadioCache::new(),
            Path::new("/nonexistent"),
            &new_portal_releases(),
            None,
        );
        let json: serde_json::Value = serde_json::from_slice(&resp.body).unwrap();
        json["challenge"].as_str().unwrap().to_string()
    }

    fn post_name_claim(challenges: &ChallengeStore, spool: &Path, body: &str) -> RouteResponse {
        route(
            "POST",
            "/api/name-claim",
            None,
            body.as_bytes(),
            challenges,
            spool,
            &DirectoryCache::new(),
            Path::new("/nonexistent"),
            &RadioCache::new(),
            Path::new("/nonexistent"),
            &new_portal_releases(),
            None,
        )
    }

    #[test]
    fn name_claim_valid_signature_spools_to_names_subdir_and_consumes_nonce() {
        let (challenges, spool) = no_state();
        let key = test_keypair();
        let pubkey_hex = HEXLOWER.encode(key.verifying_key().as_bytes());

        let challenge_hex = fresh_challenge(&challenges, spool.path());
        let sig = key.sign(&name_claim_signing_message(
            &challenge_hex,
            "walkie-talkie",
            3000,
        ));
        let sig_hex = HEXLOWER.encode(&sig.to_bytes());
        let body = format!(
            r#"{{"pubkey":"{pubkey_hex}","sig":"{sig_hex}","challenge":"{challenge_hex}","name":"walkie-talkie","port":3000,"ip":"10.42.5.23"}}"#
        );

        let resp = post_name_claim(&challenges, spool.path(), &body);
        assert_eq!(
            resp.status,
            200,
            "body: {}",
            String::from_utf8_lossy(&resp.body)
        );

        // Spooled under names/ (NOT the top-level dir the identity sweep globs).
        let spooled = spool
            .path()
            .join("names")
            .join(format!("{pubkey_hex}.json"));
        assert!(spooled.exists(), "expected name-claim at {spooled:?}");
        let rec: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&spooled).unwrap()).unwrap();
        assert_eq!(rec["name"], "walkie-talkie");
        assert_eq!(rec["port"], 3000);
        assert_eq!(
            rec["ip"], "10.42.5.23",
            "self-reported target IP must be carried to meshd"
        );
        assert_eq!(
            rec["sig"], sig_hex,
            "signature must be carried for mesh-wide verify"
        );

        // Single-use nonce: replaying the exact same claim now fails.
        let replay = post_name_claim(&challenges, spool.path(), &body);
        assert_eq!(replay.status, 400);
    }

    #[test]
    fn name_claim_app_is_outside_the_signed_preimage() {
        // The same signing function verifies with and without `app`.
        let key = test_keypair();
        let pubkey_hex = HEXLOWER.encode(key.verifying_key().as_bytes());

        let (challenges, spool) = no_state();
        let challenge_hex = fresh_challenge(&challenges, spool.path());
        let sig = key.sign(&name_claim_signing_message(
            &challenge_hex,
            "walkie-talkie",
            3000,
        ));
        let sig_hex = HEXLOWER.encode(&sig.to_bytes());
        let with_app = format!(
            r#"{{"pubkey":"{pubkey_hex}","sig":"{sig_hex}","challenge":"{challenge_hex}","name":"walkie-talkie","port":3000,"app":{{"v":1,"path":"/entry"}}}}"#
        );
        let resp = post_name_claim(&challenges, spool.path(), &with_app);
        assert_eq!(resp.status, 200, "{}", String::from_utf8_lossy(&resp.body));
        let spooled = spool
            .path()
            .join("names")
            .join(format!("{pubkey_hex}.json"));
        let rec: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&spooled).unwrap()).unwrap();
        assert_eq!(rec["app"]["v"], 1);
        assert_eq!(rec["app"]["path"], "/entry");
        assert!(
            !String::from_utf8_lossy(&name_claim_signing_message(
                &challenge_hex,
                "walkie-talkie",
                3000
            ))
            .contains("app"),
            "app must not enter the signed preimage"
        );

        let (challenges, spool) = no_state();
        let challenge_hex = fresh_challenge(&challenges, spool.path());
        let sig = key.sign(&name_claim_signing_message(
            &challenge_hex,
            "walkie-talkie",
            3000,
        ));
        let sig_hex = HEXLOWER.encode(&sig.to_bytes());
        let omitted_path = format!(
            r#"{{"pubkey":"{pubkey_hex}","sig":"{sig_hex}","challenge":"{challenge_hex}","name":"walkie-talkie","port":3000,"app":{{"v":1}}}}"#
        );
        let resp = post_name_claim(&challenges, spool.path(), &omitted_path);
        assert_eq!(resp.status, 200, "{}", String::from_utf8_lossy(&resp.body));
        let rec: serde_json::Value = serde_json::from_slice(
            &std::fs::read(
                spool
                    .path()
                    .join("names")
                    .join(format!("{pubkey_hex}.json")),
            )
            .unwrap(),
        )
        .unwrap();
        assert_eq!(rec["app"]["path"], "/");

        let (challenges, spool) = no_state();
        let challenge_hex = fresh_challenge(&challenges, spool.path());
        let sig = key.sign(&name_claim_signing_message(
            &challenge_hex,
            "walkie-talkie",
            3000,
        ));
        let sig_hex = HEXLOWER.encode(&sig.to_bytes());
        let without = format!(
            r#"{{"pubkey":"{pubkey_hex}","sig":"{sig_hex}","challenge":"{challenge_hex}","name":"walkie-talkie","port":3000}}"#
        );
        let resp = post_name_claim(&challenges, spool.path(), &without);
        assert_eq!(resp.status, 200, "{}", String::from_utf8_lossy(&resp.body));
        let rec: serde_json::Value = serde_json::from_slice(
            &std::fs::read(
                spool
                    .path()
                    .join("names")
                    .join(format!("{pubkey_hex}.json")),
            )
            .unwrap(),
        )
        .unwrap();
        assert!(rec.get("app").is_none());
    }

    #[test]
    fn name_claim_invalid_app_is_rejected_and_spools_nothing() {
        let key = test_keypair();
        let pubkey_hex = HEXLOWER.encode(key.verifying_key().as_bytes());
        for (app, error) in [
            (r#"{"v":1,"path":"//evil.example"}"#, "invalid app path"),
            (r#"{"v":2,"path":"/"}"#, "unsupported app version"),
        ] {
            let (challenges, spool) = no_state();
            let challenge_hex = fresh_challenge(&challenges, spool.path());
            let sig = key.sign(&name_claim_signing_message(
                &challenge_hex,
                "walkie-talkie",
                3000,
            ));
            let sig_hex = HEXLOWER.encode(&sig.to_bytes());
            let body = format!(
                r#"{{"pubkey":"{pubkey_hex}","sig":"{sig_hex}","challenge":"{challenge_hex}","name":"walkie-talkie","port":3000,"app":{app}}}"#
            );
            let resp = post_name_claim(&challenges, spool.path(), &body);
            assert_eq!(resp.status, 400, "{error}");
            let json: serde_json::Value = serde_json::from_slice(&resp.body).unwrap();
            assert_eq!(json["error"], error);
            assert!(
                !spool
                    .path()
                    .join("names")
                    .join(format!("{pubkey_hex}.json"))
                    .exists()
            );
        }
    }

    #[test]
    fn name_claim_wrong_signature_is_rejected_and_spools_nothing() {
        let (challenges, spool) = no_state();
        let key = test_keypair();
        let pubkey_hex = HEXLOWER.encode(key.verifying_key().as_bytes());

        let challenge_hex = fresh_challenge(&challenges, spool.path());
        // Sign the RIGHT name but claim a DIFFERENT one — a MITM rebinding the
        // name must not verify.
        let sig = key.sign(&name_claim_signing_message(
            &challenge_hex,
            "walkie-talkie",
            3000,
        ));
        let sig_hex = HEXLOWER.encode(&sig.to_bytes());
        let body = format!(
            r#"{{"pubkey":"{pubkey_hex}","sig":"{sig_hex}","challenge":"{challenge_hex}","name":"impostor","port":3000}}"#
        );

        let resp = post_name_claim(&challenges, spool.path(), &body);
        assert_eq!(resp.status, 400);
        assert!(
            !spool
                .path()
                .join("names")
                .join(format!("{pubkey_hex}.json"))
                .exists()
        );
    }

    #[test]
    fn name_claim_domain_separation_rejects_identity_style_signature() {
        // A signature over the RAW nonce (what POST /api/identity signs) must
        // NOT be replayable as a name claim — the domain prefix breaks it.
        let (challenges, spool) = no_state();
        let key = test_keypair();
        let pubkey_hex = HEXLOWER.encode(key.verifying_key().as_bytes());

        let challenge_hex = fresh_challenge(&challenges, spool.path());
        let raw_nonce = HEXLOWER.decode(challenge_hex.as_bytes()).unwrap();
        let sig = key.sign(&raw_nonce); // identity-ceremony style
        let sig_hex = HEXLOWER.encode(&sig.to_bytes());
        let body = format!(
            r#"{{"pubkey":"{pubkey_hex}","sig":"{sig_hex}","challenge":"{challenge_hex}","name":"walkie-talkie","port":3000}}"#
        );

        let resp = post_name_claim(&challenges, spool.path(), &body);
        assert_eq!(
            resp.status, 400,
            "identity signature must not satisfy a name claim"
        );
    }

    #[test]
    fn name_claim_reserved_name_is_rejected() {
        let (challenges, spool) = no_state();
        let key = test_keypair();
        let pubkey_hex = HEXLOWER.encode(key.verifying_key().as_bytes());
        let challenge_hex = fresh_challenge(&challenges, spool.path());
        let sig = key.sign(&name_claim_signing_message(&challenge_hex, "hello", 0));
        let sig_hex = HEXLOWER.encode(&sig.to_bytes());
        let body = format!(
            r#"{{"pubkey":"{pubkey_hex}","sig":"{sig_hex}","challenge":"{challenge_hex}","name":"hello"}}"#
        );
        assert_eq!(
            post_name_claim(&challenges, spool.path(), &body).status,
            400
        );
    }

    #[test]
    fn name_claim_non_normalized_name_is_rejected() {
        // Uppercase / dotted / boundary-hyphen names are rejected before any
        // signature check, so the client and server always sign identical bytes.
        for bad in ["Walkie", "a.b", "-nope", "has_underscore"] {
            let (challenges, spool) = no_state();
            let key = test_keypair();
            let pubkey_hex = HEXLOWER.encode(key.verifying_key().as_bytes());
            let challenge_hex = fresh_challenge(&challenges, spool.path());
            let sig = key.sign(&name_claim_signing_message(&challenge_hex, bad, 0));
            let sig_hex = HEXLOWER.encode(&sig.to_bytes());
            let body = format!(
                r#"{{"pubkey":"{pubkey_hex}","sig":"{sig_hex}","challenge":"{challenge_hex}","name":"{bad}"}}"#
            );
            assert_eq!(
                post_name_claim(&challenges, spool.path(), &body).status,
                400,
                "name {bad:?} should be rejected"
            );
        }
    }

    // --- coordinate stamp (bead mjolnir-mesh-6hn.5) ----------------------

    fn post_coordinate_stamp(
        challenges: &ChallengeStore,
        spool: &Path,
        directory_file: &Path,
        cache: &DirectoryCache,
        body: &str,
    ) -> RouteResponse {
        route(
            "POST",
            "/api/coordinate-stamp",
            None,
            body.as_bytes(),
            challenges,
            spool,
            cache,
            directory_file,
            &RadioCache::new(),
            Path::new("/nonexistent"),
            &new_portal_releases(),
            None,
        )
    }

    fn write_sample_directory(dir: &Path) -> std::path::PathBuf {
        let path = dir.join("directory.json");
        std::fs::write(&path, SAMPLE_DIRECTORY).unwrap();
        path
    }

    #[test]
    fn coordinate_stamp_valid_signature_spools_and_consumes_nonce() {
        let (challenges, spool) = no_state();
        let (cache, dir) = no_directory();
        let directory_path = write_sample_directory(dir.path());
        let key = test_keypair();
        let pubkey_hex = HEXLOWER.encode(key.verifying_key().as_bytes());

        let challenge_hex = fresh_challenge(&challenges, spool.path());
        let lat = 37.0_f64;
        let lon = -122.0_f64;
        let stamped_at = 1_700_000_042_u64;
        let lat_e7 = mjolnir_mesh::degrees_to_e7(lat).unwrap();
        let lon_e7 = mjolnir_mesh::degrees_to_e7(lon).unwrap();
        let sig = key.sign(&coordinate_stamp_signing_message(
            &challenge_hex,
            "n1",
            lat_e7,
            lon_e7,
            None,
            stamped_at,
        ));
        let sig_hex = HEXLOWER.encode(&sig.to_bytes());
        let body = format!(
            r#"{{"pubkey":"{pubkey_hex}","sig":"{sig_hex}","challenge":"{challenge_hex}","node_id":"n1","lat":{lat},"lon":{lon},"stamped_at":{stamped_at}}}"#
        );

        let resp = post_coordinate_stamp(&challenges, spool.path(), &directory_path, &cache, &body);
        assert_eq!(
            resp.status,
            200,
            "body: {}",
            String::from_utf8_lossy(&resp.body)
        );

        let spooled = spool
            .path()
            .join("coordinates")
            .join(format!("{pubkey_hex}.json"));
        assert!(spooled.exists(), "expected coordinate stamp at {spooled:?}");
        let rec: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&spooled).unwrap()).unwrap();
        assert_eq!(rec["node_id"], "n1");
        assert_eq!(rec["lat_e7"], lat_e7);
        assert_eq!(rec["lon_e7"], lon_e7);
        assert_eq!(rec["stamped_at_unix"], stamped_at);
        assert_eq!(rec["stamper"], pubkey_hex);
        assert!(rec.get("alt_mm").is_none(), "unmarked alt omitted: {rec}");

        // Single-use nonce.
        let replay =
            post_coordinate_stamp(&challenges, spool.path(), &directory_path, &cache, &body);
        assert_eq!(replay.status, 400);
    }

    #[test]
    fn coordinate_stamp_wrong_signature_is_rejected_and_spools_nothing() {
        let (challenges, spool) = no_state();
        let (cache, dir) = no_directory();
        let directory_path = write_sample_directory(dir.path());
        let key = test_keypair();
        let pubkey_hex = HEXLOWER.encode(key.verifying_key().as_bytes());

        let challenge_hex = fresh_challenge(&challenges, spool.path());
        // Sign node n1, claim neighbor n2 — MITM rebinding the subject.
        let lat_e7 = mjolnir_mesh::degrees_to_e7(37.0).unwrap();
        let lon_e7 = mjolnir_mesh::degrees_to_e7(-122.0).unwrap();
        let sig = key.sign(&coordinate_stamp_signing_message(
            &challenge_hex,
            "n1",
            lat_e7,
            lon_e7,
            None,
            1,
        ));
        let sig_hex = HEXLOWER.encode(&sig.to_bytes());
        let body = format!(
            r#"{{"pubkey":"{pubkey_hex}","sig":"{sig_hex}","challenge":"{challenge_hex}","node_id":"n2","lat":37.0,"lon":-122.0,"stamped_at":1}}"#
        );

        let resp = post_coordinate_stamp(&challenges, spool.path(), &directory_path, &cache, &body);
        assert_eq!(resp.status, 400);
        assert!(
            !spool
                .path()
                .join("coordinates")
                .join(format!("{pubkey_hex}.json"))
                .exists()
        );
        // Directory must not have been created on the reject path.
        assert!(
            !spool.path().join("coordinates").exists()
                || spool
                    .path()
                    .join("coordinates")
                    .read_dir()
                    .map(|d| d.count() == 0)
                    .unwrap_or(true)
        );
    }

    #[test]
    fn coordinate_stamp_unknown_node_is_rejected_and_spools_nothing() {
        let (challenges, spool) = no_state();
        let (cache, dir) = no_directory();
        let directory_path = write_sample_directory(dir.path());
        let key = test_keypair();
        let pubkey_hex = HEXLOWER.encode(key.verifying_key().as_bytes());

        let challenge_hex = fresh_challenge(&challenges, spool.path());
        let lat_e7 = mjolnir_mesh::degrees_to_e7(37.0).unwrap();
        let lon_e7 = mjolnir_mesh::degrees_to_e7(-122.0).unwrap();
        let sig = key.sign(&coordinate_stamp_signing_message(
            &challenge_hex,
            "ghost",
            lat_e7,
            lon_e7,
            None,
            1,
        ));
        let sig_hex = HEXLOWER.encode(&sig.to_bytes());
        let body = format!(
            r#"{{"pubkey":"{pubkey_hex}","sig":"{sig_hex}","challenge":"{challenge_hex}","node_id":"ghost","lat":37.0,"lon":-122.0,"stamped_at":1}}"#
        );

        let resp = post_coordinate_stamp(&challenges, spool.path(), &directory_path, &cache, &body);
        assert_eq!(resp.status, 400, "unknown node must 400");
        assert!(
            !spool.path().join("coordinates").exists()
                || !spool
                    .path()
                    .join("coordinates")
                    .join(format!("{pubkey_hex}.json"))
                    .exists()
        );
    }

    #[test]
    fn coordinate_stamp_missing_lat_lon_spools_nothing() {
        let (challenges, spool) = no_state();
        let (cache, dir) = no_directory();
        let directory_path = write_sample_directory(dir.path());
        let key = test_keypair();
        let pubkey_hex = HEXLOWER.encode(key.verifying_key().as_bytes());
        let challenge_hex = fresh_challenge(&challenges, spool.path());
        let body = format!(
            r#"{{"pubkey":"{pubkey_hex}","sig":"00","challenge":"{challenge_hex}","node_id":"n1","stamped_at":1}}"#
        );
        let resp = post_coordinate_stamp(&challenges, spool.path(), &directory_path, &cache, &body);
        assert_eq!(resp.status, 400);
        assert!(!spool.path().join("coordinates").exists());
    }

    #[test]
    fn coordinate_stamp_missing_node_id_spools_nothing() {
        let (challenges, spool) = no_state();
        let (cache, dir) = no_directory();
        let directory_path = write_sample_directory(dir.path());
        let body = r#"{"pubkey":"00","sig":"00","challenge":"00","node_id":"","lat":1.0,"lon":2.0,"stamped_at":1}"#;
        let resp = post_coordinate_stamp(&challenges, spool.path(), &directory_path, &cache, body);
        assert_eq!(resp.status, 400);
        assert!(!spool.path().join("coordinates").exists());
    }

    #[test]
    fn coordinate_stamp_neighbor_is_known() {
        let (challenges, spool) = no_state();
        let (cache, dir) = no_directory();
        let directory_path = write_sample_directory(dir.path());
        let key = test_keypair();
        let pubkey_hex = HEXLOWER.encode(key.verifying_key().as_bytes());
        let challenge_hex = fresh_challenge(&challenges, spool.path());
        let lat_e7 = mjolnir_mesh::degrees_to_e7(1.0).unwrap();
        let lon_e7 = mjolnir_mesh::degrees_to_e7(2.0).unwrap();
        let alt_mm = mjolnir_mesh::metres_to_mm(12.5).unwrap();
        let sig = key.sign(&coordinate_stamp_signing_message(
            &challenge_hex,
            "n2",
            lat_e7,
            lon_e7,
            Some(alt_mm),
            9,
        ));
        let sig_hex = HEXLOWER.encode(&sig.to_bytes());
        let body = format!(
            r#"{{"pubkey":"{pubkey_hex}","sig":"{sig_hex}","challenge":"{challenge_hex}","node_id":"n2","lat":1.0,"lon":2.0,"alt":12.5,"stamped_at":9}}"#
        );
        let resp = post_coordinate_stamp(&challenges, spool.path(), &directory_path, &cache, &body);
        assert_eq!(
            resp.status,
            200,
            "body: {}",
            String::from_utf8_lossy(&resp.body)
        );
        let rec: serde_json::Value = serde_json::from_slice(
            &std::fs::read(
                spool
                    .path()
                    .join("coordinates")
                    .join(format!("{pubkey_hex}.json")),
            )
            .unwrap(),
        )
        .unwrap();
        assert_eq!(rec["node_id"], "n2");
        assert_eq!(rec["alt_mm"], alt_mm);
    }

    fn dial_body(key: &SigningKey, challenge: &str, ip: Ipv4Addr, port: u16) -> String {
        let pubkey_hex = HEXLOWER.encode(key.verifying_key().as_bytes());
        let signed_at_ms = unix_now_ms();
        let sig = key.sign(&mjolnir_mesh::iroh_dial_signing_message(
            challenge,
            port,
            ip,
            signed_at_ms,
        ));
        let sig_hex = HEXLOWER.encode(&sig.to_bytes());
        format!(
            r#"{{"pubkey":"{pubkey_hex}","sig":"{sig_hex}","challenge":"{challenge}","port":{port},"ip":"{ip}","signed_at_ms":{signed_at_ms}}}"#
        )
    }

    fn post_dial(
        challenges: &ChallengeStore,
        spool: &Path,
        directory: &Path,
        client: Option<IpAddr>,
        body: &str,
    ) -> RouteResponse {
        route(
            "POST",
            "/api/iroh-dial",
            None,
            body.as_bytes(),
            challenges,
            spool,
            &DirectoryCache::new(),
            directory,
            &RadioCache::new(),
            Path::new("/nonexistent-radio"),
            &new_portal_releases(),
            client,
        )
    }

    #[test]
    fn iroh_dial_spools_when_the_signed_address_is_the_peer() {
        let (challenges, spool) = no_state();
        let dir = tempfile::tempdir().unwrap();
        let directory = dir.path().join("directory.json");
        let key = test_keypair();
        let ip = Ipv4Addr::new(10, 42, 7, 20);
        let challenge = fresh_challenge(&challenges, spool.path());
        let body = dial_body(&key, &challenge, ip, 4000);
        let resp = post_dial(
            &challenges,
            spool.path(),
            &directory,
            Some(IpAddr::V4(ip)),
            &body,
        );
        assert_eq!(resp.status, 200, "{}", String::from_utf8_lossy(&resp.body));
        let pubkey = HEXLOWER.encode(key.verifying_key().as_bytes());
        let spooled = spool
            .path()
            .join("iroh-dial")
            .join(format!("{pubkey}.json"));
        assert!(spooled.exists());
    }

    fn dial_entry(key: &SigningKey, ip: Ipv4Addr, signed_at_ms: u64) -> IrohDialEntry {
        let challenge = "cd".repeat(32);
        let sig = key.sign(&mjolnir_mesh::iroh_dial_signing_message(
            &challenge,
            4000,
            ip,
            signed_at_ms,
        ));
        IrohDialEntry {
            endpoint_id: HEXLOWER.encode(key.verifying_key().as_bytes()),
            ip,
            port: 4000,
            signed_at_ms,
            sig: HEXLOWER.encode(&sig.to_bytes()),
            challenge,
        }
    }

    #[test]
    fn iroh_dial_cap_refuses_a_move_without_spending_the_challenge() {
        let (challenges, spool) = no_state();
        let dir = tempfile::tempdir().unwrap();
        let directory = dir.path().join("directory.json");
        let projection = directory.with_file_name(mjolnir_mesh::PROJECTION_FILE);
        let ip = Ipv4Addr::new(10, 42, 2, 20);
        let now = unix_now_ms();
        let mut book = mjolnir_mesh::IrohDialBook::new();
        for seed in 1..=8u8 {
            let key = SigningKey::from_bytes(&[seed; 32]);
            assert_eq!(
                mjolnir_mesh::apply_iroh_dial(&mut book, dial_entry(&key, ip, now), now),
                mjolnir_mesh::DialOutcome::Inserted,
            );
        }
        let key = SigningKey::from_bytes(&[9; 32]);
        let elsewhere = Ipv4Addr::new(10, 42, 2, 10);
        assert_eq!(
            mjolnir_mesh::apply_iroh_dial(&mut book, dial_entry(&key, elsewhere, now - 1_000), now),
            mjolnir_mesh::DialOutcome::Inserted,
        );
        std::fs::write(
            &projection,
            mjolnir_mesh::iroh_dial_projection_json(&book, now),
        )
        .unwrap();
        let challenge = fresh_challenge(&challenges, spool.path());
        let body = dial_body(&key, &challenge, ip, 4000);
        let resp = post_dial(
            &challenges,
            spool.path(),
            &directory,
            Some(IpAddr::V4(ip)),
            &body,
        );
        assert_eq!(resp.status, 400);
        let error: serde_json::Value = serde_json::from_slice(&resp.body).unwrap();
        assert_eq!(error["error"], "too many dial records from this address");
        assert!(challenges.lock().unwrap().contains_key(&challenge));
        assert!(!spool.path().join("iroh-dial").exists());

        std::fs::remove_file(&projection).unwrap();
        let resp = post_dial(
            &challenges,
            spool.path(),
            &directory,
            Some(IpAddr::V4(ip)),
            &body,
        );
        assert_eq!(resp.status, 200, "{}", String::from_utf8_lossy(&resp.body));
        assert!(!challenges.lock().unwrap().contains_key(&challenge));
        let pubkey = HEXLOWER.encode(key.verifying_key().as_bytes());
        assert!(
            spool
                .path()
                .join("iroh-dial")
                .join(format!("{pubkey}.json"))
                .exists()
        );
    }

    #[test]
    fn iroh_dial_renewal_is_refused_when_the_address_holds_nine() {
        let (challenges, spool) = no_state();
        let dir = tempfile::tempdir().unwrap();
        let directory = dir.path().join("directory.json");
        let ip = Ipv4Addr::new(10, 42, 2, 20);
        let now = unix_now_ms();
        let mut book = mjolnir_mesh::IrohDialBook::new();
        for seed in 1..=8u8 {
            let key = SigningKey::from_bytes(&[seed; 32]);
            assert_eq!(
                mjolnir_mesh::apply_iroh_dial(&mut book, dial_entry(&key, ip, now), now),
                mjolnir_mesh::DialOutcome::Inserted,
            );
        }
        let key = SigningKey::from_bytes(&[9; 32]);
        let elsewhere = Ipv4Addr::new(10, 42, 2, 10);
        assert_eq!(
            mjolnir_mesh::apply_iroh_dial(&mut book, dial_entry(&key, elsewhere, now - 2_000), now),
            mjolnir_mesh::DialOutcome::Inserted,
        );
        assert_eq!(
            mjolnir_mesh::apply_iroh_dial(&mut book, dial_entry(&key, ip, now - 1_000), now),
            mjolnir_mesh::DialOutcome::Updated,
        );
        assert_eq!(book.values().filter(|entry| entry.ip == ip).count(), 9);
        std::fs::write(
            directory.with_file_name(mjolnir_mesh::PROJECTION_FILE),
            mjolnir_mesh::iroh_dial_projection_json(&book, now),
        )
        .unwrap();
        let challenge = fresh_challenge(&challenges, spool.path());
        let body = dial_body(&key, &challenge, ip, 4000);
        let resp = post_dial(
            &challenges,
            spool.path(),
            &directory,
            Some(IpAddr::V4(ip)),
            &body,
        );
        assert_eq!(resp.status, 400);
        let error: serde_json::Value = serde_json::from_slice(&resp.body).unwrap();
        assert_eq!(error["error"], "too many dial records from this address");
        assert!(challenges.lock().unwrap().contains_key(&challenge));
        assert!(!spool.path().join("iroh-dial").exists());
    }

    #[test]
    fn iroh_dial_rejects_a_spoofed_address_a_relay_and_a_listing() {
        let (challenges, spool) = no_state();
        let dir = tempfile::tempdir().unwrap();
        let directory = dir.path().join("directory.json");
        let key = test_keypair();
        let ip = Ipv4Addr::new(10, 42, 7, 20);
        let challenge = fresh_challenge(&challenges, spool.path());
        let body = dial_body(&key, &challenge, ip, 4000);
        let resp = post_dial(
            &challenges,
            spool.path(),
            &directory,
            Some(IpAddr::V4(Ipv4Addr::new(10, 42, 7, 21))),
            &body,
        );
        assert_eq!(resp.status, 400);
        assert!(!spool.path().join("iroh-dial").exists());

        let challenge = fresh_challenge(&challenges, spool.path());
        let mut with_relay = dial_body(&key, &challenge, ip, 4000);
        with_relay.pop();
        with_relay.push_str(r#","relay_url":"https://relay.example/"}"#);
        let resp = post_dial(
            &challenges,
            spool.path(),
            &directory,
            Some(IpAddr::V4(ip)),
            &with_relay,
        );
        assert_eq!(resp.status, 400);

        let list = route(
            "GET",
            "/api/iroh",
            None,
            b"",
            &challenges,
            spool.path(),
            &DirectoryCache::new(),
            &directory,
            &RadioCache::new(),
            Path::new("/nonexistent-radio"),
            &new_portal_releases(),
            None,
        );
        assert_eq!(list.status, 404);
    }

    #[test]
    fn iroh_dial_lookup_returns_one_record() {
        let (challenges, spool) = no_state();
        let dir = tempfile::tempdir().unwrap();
        let directory = dir.path().join("directory.json");
        let key = test_keypair();
        let pubkey = HEXLOWER.encode(key.verifying_key().as_bytes());
        let ip = Ipv4Addr::new(10, 42, 7, 20);
        let now = unix_now_ms();
        let body = format!(
            r#"{{"version":1,"records":{{"{pubkey}":{{"endpoint_id":"{pubkey}","ip":"{ip}","port":4000,"signed_at_ms":{now},"sig":"{}","challenge":"{}"}}}}}}"#,
            "ab".repeat(64),
            "cd".repeat(32),
        );
        std::fs::write(dir.path().join("iroh-dial.json"), body).unwrap();
        let resp = route(
            "GET",
            &format!("/api/iroh/{pubkey}"),
            None,
            b"",
            &challenges,
            spool.path(),
            &DirectoryCache::new(),
            &directory,
            &RadioCache::new(),
            Path::new("/nonexistent-radio"),
            &new_portal_releases(),
            None,
        );
        assert_eq!(resp.status, 200, "{}", String::from_utf8_lossy(&resp.body));
        assert!(resp.cors);
        let missing = route(
            "GET",
            &format!("/api/iroh/{}", "ee".repeat(32)),
            None,
            b"",
            &challenges,
            spool.path(),
            &DirectoryCache::new(),
            &directory,
            &RadioCache::new(),
            Path::new("/nonexistent-radio"),
            &new_portal_releases(),
            None,
        );
        assert_eq!(missing.status, 404);
    }
}
