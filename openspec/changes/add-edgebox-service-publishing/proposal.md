# Publish one EdgeBox service over mesh gossip

> **ACTIVE BUILD**

## Why

The EdgeBox should publish its own service. An operator starts a publisher on the Pi. It signs announcements for one local service and makes the first gossip broadcast on an isolated service-only topic. Routers verify them, carry them over gossip and project them. A visitor on the opposite AP finds the service in hello.mesh and opens the application hosted on the Pi.

## Contribution disposition

- Reuse the merged observer's iroh endpoint and persisted identity handling in `mjolnir-node`. Publishing is an explicit CLI role. Passive observation stays independently usable for diagnosis and originates nothing.
- Keep the prototype's portable participant and periodic announcement ideas. Outbound state is the one configured service and the ownership and freshness evidence the protocol needs.
- Keep the device identity across reboot. Persist the service key and its epoch in one file that moves with the wiki.
- The Pi joins an isolated service-publication topic and makes the first gossip broadcast there. The AP is a member of that topic on a dedicated endpoint. It bridges verified and approved records across the topic boundary and never bridges anything else.
- Leave the generic replicated books, local DNS server, router liveness emulation and control socket in the prototype. Existing routers already serve DNS and the directory.

## Protocol decisions

Current meshd applies incoming leased-name messages from gossip without checking a signature, and the v1 HTTP name-claim signature leaves the address, scheme, app metadata and clocks unsigned. Emitting a legacy record from the Pi would bypass the HTTP ingress assumptions. This change adds a separate signed lane. The operator's decisions are in [`steer.md`](steer.md). The protocol is in [`design.md`](design.md), now in its third revision after two send-backs ([first](reviews/2026-11-28-advise.md), [second](reviews/2026-11-28-readvise.md)). It still needs a fresh independent review and has not been accepted.

| Decision | Selected behavior |
|---|---|
| Origin | The Pi signs every announcement with the service key and broadcasts it, with swarm scope, on the service-only gossip topic. It never joins the mesh topic. |
| Ingress | A dedicated endpoint and a dedicated gossip instance on the AP's client gateway address serve one ALPN and one topic. The endpoint never dials and admits only addresses in its own client `/24`. General mesh gossip, tunnel and capability protocols stay off it. The backhaul endpoint is unchanged. |
| Roles | Publisher (signed host id, must be a direct neighbor of the ingress), forwarder (whoever delivered the message, no authority) and target (signed address and port) are kept apart. |
| Admission | Each router admits only service keys in its own allowlist file. The wiki key is provisioned first. Removal hides the service on that router. |
| Verification | The ingress router verifies approval, signature, publisher presence and target address before it bridges the bytes unchanged onto the backhaul. Every receiving router verifies again against its own allowlist and state. |
| Ownership | The wiki has a portable signing key. On migration the wiki keeps that key and name; each Pi keeps its own iroh identity. A greater epoch wins. Two hosts in one epoch hide the service on every router until a greater epoch appears; routers pass the two signed records to each other as evidence, and both publishers are told to stop. One device runs one publisher per identity file, enforced by a separate lock file. |
| Naming | `s-<16 base32 chars>.mesh`, derived from the service key alone. Two keys may both display “Wiki”. That name pattern is reserved from legacy claims. Shared short aliases are deferred. |
| Freshness | Renewal every 30 seconds. Each router, the far AP included, challenges with its own nonce every 30 seconds, carried over gossip and relayed by the ingress router. An answered nonce is the only thing that keeps the service shown, until that nonce's issue time plus 90 seconds on the router's own suspend-aware clock. A record that answers no nonce of that router refreshes nothing, so a replayed or delayed record never extends liveness and no publisher clock is trusted. Routers keep no edge state across restart. |
| Compatibility | Three appended mesh gossip variants (record, challenge, conflict evidence). Existing variants, books, mesh topic and backhaul ALPN are untouched. Receivers first, key provisioning next, publisher last. |

The source references are [meshd receive and projection](../../../crates/mjolnir-mesh/src/bin/mjolnir-meshd.rs), [backhaul transport](../../../crates/mjolnir-mesh/src/bin/meshd/transport.rs), [leased-name merge](../../../crates/mjolnir-mesh/src/crdt/leased_name.rs), [HTTP ingress](../../../crates/mjolnir-hello/src/routes.rs), and the [original contribution](https://github.com/WorldTreeNetwork/lightning-mesh/tree/461826fc6b8052553596fc8cfc889fae62f3b276/crates/mjolnir-node).

## User journey and surfaces

**Operator, on the Pi.** `mjolnir-node service-key new --out <file>` creates the service identity and prints its public key and name. `mjolnir-node publish --config <file>` runs on a laptop or as a systemd unit. Configuration supplies the identity file, the node ids of acceptable ingress routers, one friendly label, the service address and port, the scheme and an optional mini-app entry path.

- Working: progress shows `joined` once the router is a topic neighbor, each record sent, the router's verdict, challenges answered, and `projected` once the Pi resolves its own name at its gateway.
- Empty: with no ingress router as a topic neighbor the publisher reports `disconnected` and sends nothing.
- Failed: a rejected record names its reason (`not_approved`, `stale`, `wrong_address`, `not_neighbor` and so on). A copied key reports `owner_conflict` and exits. A second process on one identity file exits `identity_locked`.
- Off: stopping the publisher stops renewals. The service disappears within 90 seconds.

**Operator, on the routers.** The wiki public key is added to `/etc/mjolnir/edge-service-keys` on each router that should show it, with `deploy/openwrt/edge-service-keys.sh`. The router re-reads that file every 30 seconds. Each router's log states why a service is accepted, hidden or contested. A contested service returns only after the operator starts exactly one publisher.

**Visitor.** The existing **Services** and **Apps** surfaces on hello.mesh show the friendly label with the `s-….mesh` name beside it.

The command never claims remote success on a local send. The observer can decode the publication record where it can already join the mesh topic; it does not join the service topic. No new Lightning Admin screen, HTTP registration fallback, multi-service management or general-purpose CRDT replica is part of this change.

## Impact

One product change covers the publisher, the service ingress, the receiver and field acceptance. Deltas:

- `edgebox-service-publishing` (new capability).
- `identity-derived-ula`: one ADDED requirement that keeps the service ingress and its gossip instance separate from the backhaul endpoint. The existing backhaul requirement is not modified.
- `mesh-mini-apps`: `Apps shelf on hello.mesh` MODIFIED so an owner-qualified row falls back to its label.

Upgraded routers stop accepting legacy claims on the reserved name pattern. They also open a gossip topic on the client gateway that any device on that AP's LAN can join; such a device can see and disturb service publication on that LAN but cannot reach the mesh topic or place an unverified record on the backhaul. `design.md` lists this under Residuals and asks the reviewer and operator to confirm it. No build, fleet rollout, allowlist write on a fleet router or Pi reboot is authorized by this proposal. Each is a separate operator decision.
