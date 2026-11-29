# Tasks

- [x] Compare the service-v2 and leased-name receive, merge, replay and projection paths; specify signed fields, DNS-safe owner qualification, duplicate-key ordering during host migration, freshness validation and mixed-fleet rollout in the design before activation.
- [ ] Fresh advise after preparation
- [ ] Implement the record and ingress-frame codecs and the receiver rules with fixtures: changed fields, non-canonical forms, duplicates, stale and out-of-order records, two hosts in one epoch, equal order with different bytes, partition and rejoin, migration between two transport identities, and two owners with one friendly label.
- [ ] Implement the allowlist: file parsing, fail-closed defaults, the 64-key limit, reload, and removal that hides the service and closes its session. Add `deploy/openwrt/edge-service-keys.sh`.
- [ ] Implement challenge and anchor liveness with injected time: no anchor means hidden, issuer-only single-use nonces, the 10-second answer limit, 30-second renewal and 90-second hide measured from the proven signing time, re-anchor and anchor expiry, epoch change, receiver restart, and the arithmetic boundaries.
- [ ] Add the service ingress endpoint to meshd: gateway-address bind and rebind, single ALPN, client-subnet source rule, session and rate limits, pre-forward checks, verbatim broadcast, challenge relay and conflict notices. Prove the backhaul endpoint is unchanged and that each endpoint refuses the other's protocols.
- [ ] Project visible services into DNS and the directory from one predicate. Reserve the name pattern at every legacy ingress and suppress stored legacy entries of that shape. Title owner-qualified rows by label in hello.mesh.
- [ ] Add the explicit publisher role: service-key commands, identity-file lock and epoch, health probe, ingress session with redial, nonce batching, conflict exit and progress events. Keep `listen` passive and decode both new variants there.
- [ ] Exercise real endpoints end to end, including a three-router chain whose middle node cannot decode the new variants, in both directions. Distinguish sent, accepted, projected and reachable. Verify DNS, Services and Apps agree on each owner-qualified target.
- [ ] Supply an unprivileged Raspberry Pi boot recipe. On authorized hardware, after the operator approves the router upgrade and the key provisioning, record: the pre-upgrade check for legacy names of the reserved shape, opposite-AP reachability with an actual client response, the far AP's own answered challenge, hide after publisher stop, hide after far-router restart until re-anchored, same-name recovery after Pi reboot, and key removal on one router.

## Obligations from protocol advise (2026-11-28, contract 3a67282)

The revision addresses these in `design.md` and the deltas; the fresh readvise at `ca11f22` found the open obligations below. Acceptance is still owed.

- [ ] Resolve the offline Pi-to-router ingress, including ALPN isolation and the affected identity-derived-ula contract. See design “Client-LAN ingress” and the `identity-derived-ula` delta.
- [ ] Resolve the freshness and replay policy with the authorized decision-maker; reconcile the normative guarantee and add withheld-epoch, restart and lost-state scenarios. Operator decision in `steer.md`; see design “Liveness”.
- [ ] Define equal-order conflicting-record behavior and identity-file single-writer handling; cover copied-key simultaneous startup and partition/rejoin. See design “Ordering, copies and equal order”.
- [ ] Pin receiver arithmetic, persistence and capacity limits with boundary scenarios. Routers now persist nothing for this lane; see design “Liveness” and “Bounded state”.
- [ ] Replace the placeholder protocol delta with concrete requirements, reconcile legacy namespace behavior and the affected mini-app and transport specs, and settle H1 to H4. See the three deltas and design “What changed since the first design”.

## Not owed by this change

- Authorizing the fleet upgrade, the allowlist write on fleet routers, or a Pi reboot.
- A gossiped or owner-signed allowlist, key revocation beyond allowlist removal, and shared short aliases.

## Obligations from fresh readvise (2026-11-28, contract ca11f22)

See `reviews/2026-11-28-readvise.md`. Keep Fresh advise after preparation open until a fresh reader accepts the reconciled contract.

- [ ] R1: Record the operator's pending choice between Pi direct publication-topic gossip and Pi signing/submitting to an AP for first broadcast; reconcile steer, proposal and normative transport requirements.
- [ ] R2: Specify and prove the offline clock/drift guarantee, including repeated delay and re-anchor cycles, candidate expiry, retained freshness and router suspend; reconcile the delay-invariance and 90-second promises.
- [ ] R3: Put authenticated conflict detection before stale/duplicate filtering; define bounded symmetric contention state, propagation and recovery under reordered traffic and lost conflict notices; reconcile timeout versus greater-epoch recovery.
- [ ] R4: Use a stable lifetime lock across identity-file replacement, specify durable epoch update and counter exhaustion, and test a second process starting after rename.
- [ ] R5: Make allowlist removal detection reliable across same-size/same-mtime replacement and unreadable-file transitions, consistent with the 30-second contract.
