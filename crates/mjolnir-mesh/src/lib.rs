// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 World Tree Network Foundation and the Lightning Mesh contributors
// Lightning Mesh is dual-licensed (AGPL-3.0-or-later or commercial); see LICENSE
// and COMMERCIAL-LICENSE.md at the repository root.

//! mjolnir-mesh — networking substrate for the mjolnir router mesh.
//!
//! This crate provides the coordination primitives used by routers running
//! mjolnir-mesh on OpenWrt: a CRDT data model for shared mesh state (leases,
//! DNS, services, subnet claims), per-peer TUN tunnel interfaces over Iroh
//! QUIC, and a `babeld` config layer for cross-site routing.
//!
//! Modules:
//! - [`crdt`] — shared-state types and FWW merge
//! - [`alloc`] / [`claim_cooldown`] — subnet claim allocation on first boot
//! - [`owner_claim`] — household owner-claim ceremony, recovery, and reset
//! - [`tun`] — per-peer TUN lifecycle and Iroh-datagram encap/decap loops
//! - [`babel`] — babeld config rendering (babeld's process lifecycle is owned by
//!   procd via the `mjolnir-babeld` service, not this crate — mjolnir-mesh-m8t)
//! - [`dns_responder`] (daemon feature) — the `.mesh` zone UDP responder
//!   (sprint-002 e21.1.x)
//!
//! See `docs/network-coordination/` in the repo root for the design specs.

pub mod alloc;
pub mod app_marker;
pub mod babel;
pub mod bootstrap;
pub mod capability_beacon;
pub mod capability_transport;
pub mod claim_cooldown;
pub mod crdt;
#[cfg(all(test, feature = "daemon"))]
mod dns_conformance_tests;
#[cfg(feature = "daemon")]
pub mod dns_responder;
pub mod heal;
pub mod https_acme;
pub mod https_alias;
pub mod https_dns;
pub mod https_front_desk;
pub mod https_issuance;
mod https_label;
pub mod https_status;
pub mod led;
pub mod owner_claim;
pub mod radio;
pub mod roam;
pub mod roam_assist;
pub mod roster;
pub mod tun;

pub use app_marker::{
    AppMarker, AppMarkerError, publish_txt_with_marker, validate_app_marker,
    validate_txt_app_marker,
};
pub use crdt::{
    coordinate::{
        CoordinateBook, CoordinateProjection, CoordinateStamp, MICRODEGREES, degrees_to_e7,
        metres_to_mm, project_coordinate,
    },
    dns::DnsEntry,
    egress::{DefaultRoute, EXCLUDED_EGRESS_IFACES, EgressAd, ProbeHysteresis, classify_egress},
    gossip::GossipMessage,
    hlc::{HLC, HlcClock, observe_hlc, tick_hlc},
    iroh_dial::{
        DIAL_DOMAIN, DialError, DialOutcome, IrohDialBook, IrohDialEntry, MAX_PER_SOURCE,
        PROJECTION_FILE, RESOLVE_STALE_MS, apply as apply_iroh_dial,
        ingest_spool as ingest_iroh_dial_spool, lookup_json as lookup_iroh_dial_json,
        projection_json as iroh_dial_projection_json,
        projection_source_at_cap as iroh_dial_source_at_cap, reap as reap_iroh_dials,
        signing_message as iroh_dial_signing_message, unix_now_ms,
        validate_submission as validate_iroh_dial, write_projection as write_iroh_dial_projection,
    },
    lease::{
        LeaseBook, LeaseEntry, LeaseFileEntry, LeasePoll, apply_lease, fresh_acks, gateway_v4,
        mac_key, merge_lease, parse_lease_file, parse_mac, reap_expired, render_hostsfile,
        render_roam_static_conf,
    },
    leased_name::{LEASE_TTL_MS, LeasedName, LeasedNameBook, apply_leased_name, name_owned_by},
    liveness::{LivenessTracker, monotonic_now_ms},
    merge::{
        MergeResult, ReservedServiceName, apply_coordinate, merge_coordinate, merge_node_name,
        merge_peer_addr, merge_service, merge_service_v2, merge_subnet_claim, merge_user,
        resolve_subnet_conflict,
    },
    neighbour_report::{
        NeighbourReportBook, NeighbourReportEntry, apply_neighbour_report, bssid_key,
        merge_neighbour_report, parse_bssid, reap_expired_neighbour_reports,
    },
    node_name::{NodeNameBook, NodeNameEntry},
    peer_addr::{AddrBook, PeerAddrEntry},
    service::{
        DeviceHostError, LostName, LostNameMap, RESERVED_SERVICE_NAMES, ServiceBook, ServiceBookV2,
        ServiceEntry, ServiceEntryV2, ServiceTombstone, ServiceTombstoneBook, device_service_key,
        is_reserved_service_name, node_scope_label, normalize_device_host, parse_host_mac,
    },
    service_apply::{
        PublishOutcome, ServicePublishError, UnpublishOutcome, apply_service_publish_v2,
        apply_service_publish_v2_tracking_loss, apply_service_unpublish_v2, publish_service_v2,
    },
    subnet::SubnetClaim,
    sync::{GossipError, GossipSync, GossipTransport},
    users::{UserBook, UserEntry},
};
pub use https_label::{
    HTTPS_APP_LABEL_CONTEXT, HTTPS_NODE_LABEL_CONTEXT, HttpsLabelKind, house_mesh_label,
    https_label, is_house_mesh_label, is_https_key_label, mesh_label_from_guild_text,
};
pub use roster::{PeerEntry, PeerRoster, RosterError};
