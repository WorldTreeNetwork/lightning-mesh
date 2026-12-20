// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 World Tree Network Foundation and the Lightning Mesh contributors
// Lightning Mesh is dual-licensed (AGPL-3.0-or-later or commercial); see LICENSE
// and COMMERCIAL-LICENSE.md at the repository root.

//! The network half of HTTPS issuance (openspec change `add-https-aliases`).
//!
//! `mjolnir-mesh` defines the socket-free seams and the owner-authorization
//! rules. This crate supplies what touches a network or a disk:
//!
//! - [`directory`]: RFC 8555 over HTTPS, the [`DirectoryTransport`] for any
//!   issuer whose directory URL is configured.
//! - [`jws`]: the ACME account key and external account binding.
//! - [`cert`]: the host-local TLS key, its CSR, and certificate fields.
//! - [`install`]: atomic replacement of the listener's key and chain.
//! - [`renew`]: the renewal policy (aggressive by default, inside issuer limits).
//! - [`node`]: one machine from no certificate to an installed, renewed one.
//! - [`cloudflare`]: the DNS-01 TXT writer for zones hosted on Cloudflare.
//! - [`challtestsrv`]: the TXT writer for a local Pebble test run.
//!
//! Names are always an input here. Nothing in this crate constructs or
//! interprets the shape of an HTTPS hostname.
//!
//! [`DirectoryTransport`]: mjolnir_mesh::https_acme::DirectoryTransport

pub mod cert;
pub mod challtestsrv;
pub mod cloudflare;
mod der;
pub mod directory;
pub mod install;
pub mod jws;
pub mod node;
pub mod renew;
