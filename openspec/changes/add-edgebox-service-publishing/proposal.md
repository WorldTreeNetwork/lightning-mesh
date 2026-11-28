# Publish one EdgeBox service over mesh gossip

> **PENDING**

## Why

The EdgeBox should participate as a mesh peer in its own right. An operator starts a publisher on the Pi. It connects to a gossip neighbor and originates records for one local service. Routers receive, validate and project those records. A visitor on the opposite AP discovers the service in hello.mesh and opens the application hosted on the Pi.

## Contribution disposition

- Reuse the merged observer’s iroh endpoint, persisted identity handling, peer tickets and topic subscription where suitable. Keep publishing an explicit CLI role. Passive observation stays independently usable for diagnosis.
- Keep the prototype’s portable participant and periodic announcement ideas. Limit outbound application state to the configured service and any ownership or freshness evidence the reviewed protocol needs.
- Retain persistent identity across reboot. Persist only the additional owner state the chosen ordering rules require.
- Leave the generic replicated books, local DNS server, router liveness emulation and control socket in the prototype. Existing routers already serve DNS and the directory. The old prototype lacked a local publish operation and neither its synthesized endpoint list nor its state reload met the field goal.

## Protocol decisions before implementation

Current meshd applies incoming service and leased-name messages; the immediate gossip neighbor can be a forwarder. The v1 HTTP name-claim signature covers a router challenge, name and port. It leaves the address, scheme, app metadata and renewal clocks outside that signature. Simply emitting a legacy leased-name record from the Pi would bypass the HTTP ingress assumptions. The review must decide:

| Decision | Recommended starting point | Evidence needed for acceptance |
|---|---|---|
| Ownership | A persistent service owner signs the record; every consuming router verifies before applying it. Specify how the service key relates to the iroh node identity. | Forwarding preserves verification. A different peer or changed destination cannot acquire the owner's authority. Specify canonical signed fields, domain, key lifecycle and reserved labels. |
| Refresh and stop | Renew only while the configured local service is healthy. Define signed ordering and bounded freshness independent of delivery time. Start with lease expiry for abrupt loss. | Choose cadence, freshness and ownership retention; specify clock skew, duplicate/reordered renewals, delayed replay after expiry, durable restart state, and whether an explicit signed withdrawal is necessary. |
| Conflicts | Define deterministic arbitration for distinct keys and same-owner updates. Preserve the winning record across partitions, reordering and restarts. | Specify tie-break and reclaim rules, conflicts with existing router-owned and HTTP-leased names, DNS/directory precedence and how an operator discovers a loss. |
| Compatibility | Evaluate a separately identifiable signed record against safe reuse of an existing variant. Preserve existing postcard discriminants and legacy publication paths. | Demonstrate old/new reader behavior, receiver deployment prerequisites and identical DNS/directory results on participating routers. A wire receipt alone cannot establish projection. |

The transport direction is decided. These protocol choices are proposals for review. The source references are [meshd receive and projection](../../../crates/mjolnir-mesh/src/bin/mjolnir-meshd.rs), [leased-name merge](../../../crates/mjolnir-mesh/src/crdt/leased_name.rs), [HTTP ingress](../../../crates/mjolnir-hello/src/routes.rs), and the [original contribution](https://github.com/WorldTreeNetwork/lightning-mesh/tree/461826fc6b8052553596fc8cfc889fae62f3b276/crates/mjolnir-node).

## User journey and surfaces

The proposed terminal entry point is `mjolnir-node publish --config <file>`, suitable for a laptop or a systemd unit on the Pi. Configuration supplies a bootstrap peer/ticket, key location, one service name, its routable address and port, scheme and optional mini-app entry path. Progress distinguishes neighbor connectivity, local broadcast, an independently observed record and verified client reachability. With zero peers the operator can see the disconnected state. The command never claims remote success on local send alone.

The AP3000 and m3000 run compatible receiver software if the contract requires it. The visitor uses the existing **Services** or **Apps** surface on hello.mesh. The observer can independently decode the selected publication record. No new Lightning Admin screen, HTTP registration fallback, multi-service management or general-purpose CRDT replica is part of this change.

## Impact

One product change covers the smallest interoperable publisher and receiver plus field acceptance. The intended capability is `edgebox-service-publishing`. Revisit the living specs touched by the chosen protocol before activation. No build, fleet rollout or Pi reboot is authorized by this steering decision.
