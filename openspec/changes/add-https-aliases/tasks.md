# Tasks

Authoritative owed work is bead `mjolnir-mesh-b6j.1`. These boxes mirror what
this change owes once activated.

- [x] Human activation (banner to ACTIVE BUILD) — Duke named `add-https-aliases` / `b6j.1` 2026-09-15
- [x] Advise by an independent non-Claude reader (Sol, Astra-6 or Grok); accept before act
  - r1 send-back, r2 send-back, r3 **accept** (`reviews/2026-09-15-advise-r3.md`, READER sol-arch-review)
- [x] Resolve advise open questions: 80-bit RFC 4648 base32; resolution records in this change (not ai0.9); tiny_http+rustls/ring measured on aarch64; WTN best-effort adapter for the project zone (`design.md` Pins)
- [x] Label function shared by meshd, mjolnir-hello and hello-mesh-web, with test vectors
- [x] meshd: forward and rebind-exempt only `<mesh-label>.<zone>`; `AliasTable` answering from verified owner-signed records; negative tests (forged record, parent zone)
- [x] Issuance authorization format (`mjolnir-https-issuance:v1`), signer side and verifier side, with replay, expiry and wrong-key vectors
- [x] DNS adapter (replaceable; runs for `mesh.worldtree.network` and for bring-your-own zones)
- [x] ACME client on app hosts and routers (DNS-01, `classic` profile, ARI, gateway courier)
- [x] mjolnir-hello TLS on the router's own key-label origin; cert and key in `/etc/mjolnir/` kept across sysupgrade
- [ ] RAM, flash and handshake measured on aarch64 fleet hardware
- [x] hello.mesh Services renders `https_names` (ok, due, failing, expired; no valid link when expired)
- [x] meshd fills `https_names` from installed certificate records (`var/run/mjolnir/https-names.json`)
- [x] Docs: `docs-web/content/join` (services and HTTPS), `docs/deploy/mesh-app-publishing.md`, storage-node D4 marked decided
- [x] Advise send-back: reconcile `proposal.md` ownership of HTTPS resolution records and specify the versioned, canonical owner-signed AliasTable record plus conflict/removal behavior and verification vectors
- [x] Advise send-back: distinguish label owner/node authorization keys from host-local TLS CSR keys, and make 80-bit label collisions fail closed end-to-end with negative vectors
- [x] Advise send-back: pin the byte-exact issuance-authorization encoding, normalized identifiers, signature envelope/domain separation, and golden/malformed/wrong-CSR vectors
- [x] Re-advise after send-back amendments (same non-Claude family)
- [x] Re-advise r2 send-back: compact JSON (no whitespace, fixed key order, unescaped `/`, shortest-decimal integers) plus three-line envelope; golden-byte vectors owed at implementation
- [x] Re-advise r2 send-back: per-label owner_pubkey collision set never GC; equal-seq different payloads fail closed
- [x] Re-advise after r2 send-back amendments (same non-Claude family) — r3 accept

## Live issuance (reopened 2026-12-20)

The checked boxes above for the DNS adapter and the ACME client cover the
library seams and scripted tests only (`DirectoryTransport` and
`ChallengeTxtWriter` have no network implementation; nothing calls
`AcmeClient` outside tests; `mjolnir.https.mesh_label` was set by nothing). No
node can obtain a certificate yet. Owed before this change can fold:

- [x] Network `DirectoryTransport`: RFC 8555 over HTTPS (JWS, nonces, account, Retry-After), directory URL configurable so a second issuer works, external account binding supported; exercised against a local Pebble
  - `crates/mjolnir-acme` (`directory.rs`, `jws.rs`). Rerun: `crates/mjolnir-acme/pebble/run.sh` (Pebble v2.8.0, plain and EAB-required passes)
- [ ] Provider `ChallengeTxtWriter` for the project zone (`worldtree.network` is hosted on Cloudflare) and the adapter service that fronts it; bring-your-own zones stay pluggable
  - Built: `CloudflareTxtWriter` (`crates/mjolnir-acme/src/cloudflare.rs`), tested against a local mock only. Never run against the real Cloudflare API: no token existed
  - Owed: the adapter itself. Its host is decided (Duke 2026-12-20: the existing Mjolnir gateway, which holds the Cloudflare token); the courier-to-adapter contract is not (`design.md` "Live issuance"). The writer here then serves bring-your-own zones
- [ ] Certificate install and renewal into the mjolnir-hello TLS listener, end to end on one node with no manual step
  - Built: `mjolnir-hello --https-config` for a machine that is host, gateway and gate at once; atomic install; listener hot-reload; `https-names.json` record. Proven against Pebble on a dev machine, including a strict TLS client against hello's listener
  - Owed: a run on a real node; the host-to-courier hop for a host that is not its own gateway
- [x] Renewal default is aggressive (Duke 2026-12-20): renew whenever a gateway is online and the certificate is older than a short floor, not only inside the ARI window, to keep offline runway near the maximum; stay inside issuer limits
  - Floor 7 days; at most 3 certificates per name per rolling 7 days; backoff 15 min to 12 h; `Retry-After` honored (`crates/mjolnir-acme/src/renew.rs`; spec delta in "Honest renewal and expiry")
- [x] Name shape per owner steer 2026-12-20: no `a-`/`n-` prefix, per-role domain-separated key label, mesh label = 40-bit house prefix in base32; old form removed; shared fixtures regenerated (`design.md` "Owner steer 2026-12-20")
- [x] `mesh_label` provisioning
  - The source is the house prefix; meshd derives the label from `/etc/mjolnir/house-guild-id`; `mjolnir.https.mesh_label` is not read
  - The router composes its own front desk name from node key, guild and zone (`mjolnir_mesh::https_front_desk`); hello's TLS listener and issuance loop share it; `mjolnir.hello.tls_name` and `fqdn` are gone as sources (check-only if present)
  - The suffix follows a guild assigned, changed or removed while meshd runs (`house_suffix_loop`, `HouseSuffixWatch`), removing the left house's entries
  - Proof: Pebble harness, plain and EAB: no guild means no attempt, then a guild is written and the node issues, installs, renews and serves the name it derived, with no name written anywhere. Operator setting left: the zone, only for a bring-your-own zone. Not yet run on a real router (that is the box above)
- [ ] Independent advise on the 2026-12-20 name-shape steer (it amends pin 1 after the r3 accept)
- [ ] Let's Encrypt rate-limit increase request filed (human)

