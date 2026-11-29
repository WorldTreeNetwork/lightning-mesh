# Publish one EdgeBox service over mesh gossip

> **ACTIVE BUILD**

## Why

The EdgeBox should publish its own service. An operator starts a publisher on the Pi. It signs announcements for one local service and hands them to its AP. Routers verify them, carry them over gossip and project them. A visitor on the opposite AP finds the service in hello.mesh and opens the application hosted on the Pi.

## Contribution disposition

- Reuse the merged observer's iroh endpoint and persisted identity handling in `mjolnir-node`. Publishing is an explicit CLI role. Passive observation stays independently usable for diagnosis and originates nothing.
- Keep the prototype's portable participant and periodic announcement ideas. Outbound state is the one configured service and the ownership and freshness evidence the protocol needs.
- Keep the device identity across reboot. Persist the service key and its epoch in one file that moves with the wiki.
- **Transport interpretation pending confirmation:** in this draft the publisher does not join a gossip topic. The operator's admission decision keeps general mesh protocols off the client LAN, so the Pi talks to a service-only ingress and its AP forwards the signed bytes.
- Leave the generic replicated books, local DNS server, router liveness emulation and control socket in the prototype. Existing routers already serve DNS and the directory.

## Protocol decisions

Current meshd applies incoming leased-name messages from gossip without checking a signature, and the v1 HTTP name-claim signature leaves the address, scheme, app metadata and clocks unsigned. Emitting a legacy record from the Pi would bypass the HTTP ingress assumptions. This change adds a separate signed lane. The operator's decisions are in [`steer.md`](steer.md). The protocol is in [`design.md`](design.md) and still needs a fresh independent review.

| Decision | Selected behavior |
|---|---|
| Origin | The Pi signs every announcement with the service key. No HTTP name claim. |
| Ingress | A dedicated endpoint on the AP's client gateway address serves one publication protocol. Gossip, tunnel and capability protocols are not reachable there. The backhaul endpoint is unchanged. |
| Admission | Each router admits only service keys in its own allowlist file. The wiki key is provisioned first. Removal hides the service on that router. |
| Verification | The ingress router verifies before forwarding the bytes unchanged. Every receiving router verifies again against its own allowlist and state. |
| Ownership | The wiki has a portable signing key. On migration the wiki keeps that key and name; each Pi keeps its own iroh identity. A greater epoch wins. Two live hosts in one epoch hide the service and both publishers stop. |
| Naming | `s-<16 base32 chars>.mesh`, derived from the service key alone. Two keys may both display “Wiki”. That name pattern is reserved from legacy claims. Shared short aliases are deferred. |
| Freshness | Renewal every 30 seconds, hidden at 90 seconds. Each router, the far AP included, shows the service only after the live publisher answers that router's own nonce, carried over gossip and relayed by the ingress router. Liveness is measured from when the nonce was issued, so a replayed or delayed record never extends it. Routers keep no edge state across restart. |
| Compatibility | Two appended gossip variants. Existing variants, books, topic and backhaul ALPN are untouched. Receivers first, key provisioning next, publisher last. |

The source references are [meshd receive and projection](../../../crates/mjolnir-mesh/src/bin/mjolnir-meshd.rs), [backhaul transport](../../../crates/mjolnir-mesh/src/bin/meshd/transport.rs), [leased-name merge](../../../crates/mjolnir-mesh/src/crdt/leased_name.rs), [HTTP ingress](../../../crates/mjolnir-hello/src/routes.rs), and the [original contribution](https://github.com/WorldTreeNetwork/lightning-mesh/tree/461826fc6b8052553596fc8cfc889fae62f3b276/crates/mjolnir-node).

## User journey and surfaces

**Operator, on the Pi.** `mjolnir-node service-key new --out <file>` creates the service identity and prints its public key and name. `mjolnir-node publish --config <file>` runs on a laptop or as a systemd unit. Configuration supplies the identity file, the node ids of acceptable ingress routers, one friendly label, the service address and port, the scheme and an optional mini-app entry path.

- Working: progress shows the session, each record sent, the router's verdict, challenges answered, and `projected` once the Pi resolves its own name at its gateway.
- Empty: with no ingress reachable the publisher reports `disconnected` and sends nothing.
- Failed: a rejected record names its reason (`not_approved`, `stale`, `wrong_address` and so on). A copied key reports `owner_conflict` and exits.
- Off: stopping the publisher stops renewals. The service disappears within 90 seconds.

**Operator, on the routers.** The wiki public key is added to `/etc/mjolnir/edge-service-keys` on each router that should show it, with `deploy/openwrt/edge-service-keys.sh`. Each router's log states why a service is accepted, hidden or contested.

**Visitor.** The existing **Services** and **Apps** surfaces on hello.mesh show the friendly label with the `s-….mesh` name beside it.

The command never claims remote success on a local send. The observer can decode the publication record where it can already join gossip. No new Lightning Admin screen, HTTP registration fallback, multi-service management or general-purpose CRDT replica is part of this change.

## Impact

One product change covers the publisher, the service ingress, the receiver and field acceptance. Deltas:

- `edgebox-service-publishing` (new capability).
- `identity-derived-ula`: one ADDED requirement that keeps the service ingress separate from the backhaul endpoint. The existing backhaul requirement is not modified.
- `mesh-mini-apps`: `Apps shelf on hello.mesh` MODIFIED so an owner-qualified row falls back to its label.

Upgraded routers stop accepting legacy claims on the reserved name pattern. No build, fleet rollout, allowlist write on a fleet router or Pi reboot is authorized by this proposal. Each is a separate operator decision.
