// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 World Tree Network Foundation and the Lightning Mesh contributors
// Lightning Mesh is dual-licensed (AGPL-3.0-or-later or commercial); see LICENSE
// and COMMERCIAL-LICENSE.md at the repository root.

//! `mjolnir-hello` — the hello.mesh front desk server.
//!
//! Serves the embedded static frontend bundle and (starting with S3/S4) a
//! read-only JSON API + identity ingest over mesh state written by
//! `mjolnir-meshd`. This binary is standalone: it depends on the
//! `mjolnir-mesh` library with default features only (no `daemon` feature, so
//! no iroh) and runs fully independently of `mjolnir-meshd` — a node runs the
//! mesh fine without the front desk. See
//! docs/network-coordination/hello-mesh-service.md §3 and bead
//! mjolnir-mesh-bl2.

mod apps;
mod assets;
mod claim_relay;
mod config;
mod guildspace;
mod portal;
mod routes;
mod tls;

use clap::Parser;
use std::sync::Arc;
use tiny_http::{Header, Response, Server};
use tracing::info;

use config::Config;
use portal::new_portal_releases;
use routes::{DirectoryCache, RadioCache, new_challenge_store, route};

fn main() {
    tracing_subscriber::fmt::init();
    let config = Config::parse();

    let challenges = new_challenge_store();
    let directory_cache = Arc::new(DirectoryCache::new());
    let radio_cache = RadioCache::new();
    let releases = new_portal_releases();
    apps::start_refresher(Arc::clone(&directory_cache), config.directory_file.clone());

    let server = Server::http(&config.bind).unwrap_or_else(|err| {
        panic!("failed to bind {}: {err}", config.bind);
    });
    info!(bind = %config.bind, "mjolnir-hello listening");

    // Share portal releases, challenges and caches across both origins.
    let tls_listener = match tls::start(&config) {
        Ok(listener) => listener,
        Err(err) => {
            tracing::warn!(%err, "TLS listener disabled");
            None
        }
    };
    let serve = |server: Server, origin: Option<tls::Origin>| {
        for request in server.incoming_requests() {
            let request = match &origin {
                Some(origin) => match origin.check_request(request) {
                    Some(request) => request,
                    None => continue,
                },
                None => request,
            };
            handle_request(
                request,
                &config,
                &challenges,
                &directory_cache,
                &radio_cache,
                &releases,
            );
        }
    };
    std::thread::scope(|scope| {
        if let Some((server, origin)) = tls_listener {
            let serve = &serve;
            scope.spawn(move || serve(server, Some(origin)));
        }
        serve(server, None);
    });
}

fn handle_request(
    mut request: tiny_http::Request,
    config: &Config,
    challenges: &routes::ChallengeStore,
    directory_cache: &DirectoryCache,
    radio_cache: &RadioCache,
    releases: &portal::PortalReleases,
) {
    let method = request.method().as_str().to_string();
    let url = request.url().to_string();
    // Which client is asking — the key the captive-portal pass-through is
    // recorded against (bead a0u). Clients are on this node's own /24, so
    // the peer address is the client; there is no proxy in front of us.
    let client_ip = request.remote_addr().map(|addr| addr.ip());

    let mut body = Vec::new();
    if let Err(err) = request.as_reader().read_to_end(&mut body) {
        tracing::warn!(%err, "failed to read request body");
    }

    let resp = route(
        &method,
        &url,
        config.static_root.as_deref(),
        &body,
        challenges,
        &config.spool_dir,
        directory_cache,
        &config.directory_file,
        radio_cache,
        &config.radio_file,
        releases,
        client_ip,
    );

    let content_type = Header::from_bytes(&b"Content-Type"[..], resp.content_type.as_bytes())
        .expect("valid content-type header");

    let mut response = Response::from_data(resp.body)
        .with_status_code(resp.status)
        .with_header(content_type);

    // Cross-origin read access for the browser topology aggregator (ng9).
    if resp.cors {
        let cors = Header::from_bytes(&b"Access-Control-Allow-Origin"[..], &b"*"[..])
            .expect("valid CORS header");
        response.add_header(cors);
    }

    // ncy.4: hello.mesh application HTML must not be framed by a foreign
    // origin. Captive probes and `/api/*` leave this unset.
    if resp.frame_ancestors_self {
        let csp = Header::from_bytes(
            &b"Content-Security-Policy"[..],
            &b"frame-ancestors 'self'"[..],
        )
        .expect("valid CSP header");
        response.add_header(csp);
    }

    // The front desk's service worker and manifest are always revalidated.
    if let Some(value) = routes::cache_control_for(&url) {
        let cache = Header::from_bytes(&b"Cache-Control"[..], value.as_bytes())
            .expect("valid Cache-Control header");
        response.add_header(cache);
    }

    if let Err(err) = request.respond(response) {
        tracing::warn!(%err, "failed to respond to request");
    }
}
