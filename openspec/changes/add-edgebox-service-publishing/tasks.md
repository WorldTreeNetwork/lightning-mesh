# Tasks

- [x] Compare the service-v2 and leased-name receive, merge, replay and projection paths; specify signed fields, DNS-safe owner qualification, duplicate-key ordering during host migration, freshness validation and mixed-fleet rollout in the design before activation.
- [x] Fresh advise after preparation — accepted at c43b7d6; see `reviews/2026-11-28-evidence-readvise.md` for the input contract hash.
- [ ] Implement the record, `EdgeTopicMessage` and three mesh-variant codecs and the receiver classification with fixtures: changed fields, non-canonical forms, duplicates, stale and out-of-order records, conflict found before the stale filter, two hosts in one epoch in every order, latched contention, evidence broadcast and receipt, equal order with different bytes from one host, partition and rejoin, migration between two transport identities, and two owners with one friendly label.
- [ ] Implement the allowlist: file parsing, fail-closed defaults, the 64-key and 64 KiB limits, content re-read on every poll, same-size replacement, unreadable transitions, and removal that hides the service and closes the publisher's connection. Add `deploy/openwrt/edge-service-keys.sh`.
- [ ] Implement nonce liveness with an injected suspend-aware clock: no answered nonce means hidden, issuer-only single-use nonces, `fresh_until` equal to nonce issue time plus 90 seconds and written by nothing else, unchallenged renewals that refresh nothing, the 30-second challenge schedule with 5-second retry, epoch change, receiver restart and suspend, and the six-hour drift and delay soak.
- [ ] Before building on them, confirm the design's implementation assumptions 1 to 5 against the pinned iroh and iroh-gossip with throwaway tests; report any that fail instead of working around them.
- [ ] Add the service ingress to meshd: gateway-address bind and rebind, a dedicated gossip instance on one ALPN and one topic, the no-dial and source-address hooks, path watching, connection and rate limits, the ingest checks with publisher, forwarder and target kept apart, verbatim bridging, neighbor-scope challenge relay, verdicts and conflict notices. Prove the backhaul endpoint is unchanged with the positive and negative isolation tests in the design.
- [ ] Project visible services into DNS and the directory from one predicate. Reserve the name pattern at every legacy ingress and suppress stored legacy entries of that shape. Title owner-qualified rows by label in hello.mesh.
- [ ] Add the explicit publisher role: service-key commands, the separate lifetime lock file, durable epoch with directory sync, counter exhaustion, health probe, service-topic join and rejoin with no inbound and no unconfigured outbound connection, swarm-scope record broadcast, nonce answering, conflict exit and progress events. Keep `listen` passive and decode the three mesh variants there.
- [ ] Exercise real endpoints end to end, including a three-router chain whose middle node cannot decode the new variants, in both directions. Distinguish sent, accepted, projected and reachable. Verify DNS, Services and Apps agree on each owner-qualified target.
- [ ] Supply an unprivileged Raspberry Pi boot recipe. On authorized hardware, after the operator approves the router upgrade and the key provisioning, record: the pre-upgrade check for legacy names of the reserved shape, opposite-AP reachability with an actual client response, the far AP's own answered nonce, a capture showing no mesh-topic traffic and no out-of-subnet packet on the ingress port, hide after publisher stop, hide after far-router restart until answered again, same-name recovery after Pi reboot, and key removal on one router.

## Obligations from protocol advise (2026-11-28, contract 3a67282)

The revision addresses these in `design.md` and the deltas; the fresh readvise at `ca11f22` found the open obligations below. Accepted as contract obligations by `reviews/2026-11-28-evidence-readvise.md` at c43b7d6; implementation tests remain owed.

- [x] Resolve the offline Pi-to-router ingress, including ALPN isolation and the affected identity-derived-ula contract. See design “Client-LAN ingress” and the `identity-derived-ula` delta.
- [x] Resolve the freshness and replay policy with the authorized decision-maker; reconcile the normative guarantee and add withheld-epoch, restart and lost-state scenarios. Operator decision in `steer.md`; see design “Liveness”.
- [x] Define equal-order conflicting-record behavior and identity-file single-writer handling; cover copied-key simultaneous startup and partition/rejoin. See design “Ordering, copies and equal order”.
- [x] Pin receiver arithmetic, persistence and capacity limits with boundary scenarios. Routers now persist nothing for this lane; see design “Liveness” and “Bounded state”.
- [x] Replace the placeholder protocol delta with concrete requirements, reconcile legacy namespace behavior and the affected mini-app and transport specs, and settle H1 to H4. See the three deltas and design “What changed since the first design”.

## Not owed by this change

- Authorizing the fleet upgrade, the allowlist write on fleet routers, or a Pi reboot.
- A gossiped or owner-signed allowlist, key revocation beyond allowlist removal, and shared short aliases.
- Admission control for who may join the service topic on the client LAN. The design lists the consequence under Residuals and raises it as an open question.

## Obligations from fresh readvise (2026-11-28, contract ca11f22)

See `reviews/2026-11-28-readvise.md`. Fresh acceptance of the reconciled contract is recorded in `reviews/2026-11-28-evidence-readvise.md`.

The third design revision responds to each item below. The fresh Pi-first reader resolved R1, R4 and R5 as contract obligations; R2 and R3 are now resolved by the evidence readvise at c43b7d6. This closes contract obligations only, not implementation validation.

- [x] R1: Record the operator's pending choice between Pi direct publication-topic gossip and Pi signing/submitting to an AP for first broadcast; reconcile steer, proposal and normative transport requirements.
  - Response: the operator chose Pi-first gossip on an isolated service topic (`steer.md`, “First broadcast”, `47572a7`). See design “Service topic” and “Three roles”, and the requirements `Explicit, direct publication`, `Isolated service topic on the client LAN` and `Publisher, forwarder and target stay distinct`. Isolation was checked against the pinned iroh sources (design findings S1 to S12); one hole was found and closed (S7, S8).
- [x] R2: Specify and prove the offline clock/drift guarantee, including repeated delay and re-anchor cycles, candidate expiry, retained freshness and router suspend; reconcile the delay-invariance and 90-second promises.
  - Response: anchors, `run_ms` and extrapolation are removed. `fresh_until` is the issue time of the router's own answered nonce plus 90 seconds on a suspend-aware clock, and nothing else writes it. See design “Liveness” and the requirement `Liveness comes only from an answered local challenge`.
- [x] R3: Put authenticated conflict detection before stale/duplicate filtering; define bounded symmetric contention state, propagation and recovery under reordered traffic and lost conflict notices; reconcile timeout versus greater-epoch recovery.
  - Response: classification precedes the stale filter; contention latches until a greater epoch, with no timeout; routers exchange the two signed records as evidence; notices repeat on every record; one host's equal order is a byte-ordered tie, not a conflict. See design “Ordering, copies and conflict” and the requirement `Ordering, copied keys and conflict`.
- [x] R4: Use a stable lifetime lock across identity-file replacement, specify durable epoch update and counter exhaustion, and test a second process starting after rename.
  - Response: see design “Publisher” under ordering and the requirement `Single writer and durable epoch on the publisher`.
- [x] R5: Make allowlist removal detection reliable across same-size/same-mtime replacement and unreadable-file transitions, consistent with the 30-second contract.
  - Response: the file content is re-read and compared on every poll. See design “Admission” and the requirement `Approved service keys`.

## Obligations from Pi-first advise (2026-11-28, contract 56fe385)

See `reviews/2026-11-28-pi-first-advise.md` (send-back). R1, R4 and R5 above were resolved as contracts. The evidence readvise at c43b7d6 accepts P1–P3 below and closes Fresh advise; their specified implementation tests remain open in the build tasks above.

- [x] P1: Make conflict-evidence dissemination survive publisher shutdown and loss/rejoin, or explicitly narrow the convergence promise. Test missed initial evidence followed by both publishers stopping and a third router rejoining without new records; state the memory-only restart limit.
- [x] P2: Reconcile the isolation SHALLs with verified conflict-evidence export and the gossip-installed, unused address lookup. Pin the narrow exceptions and a same-LAN-conflict-to-far-router boundary test.
- [x] P3: Reconcile delay/batching scenarios with nonce eviction and stale-record rejection. Preserve the 90-second safety bound; test five retry nonces before a delayed answer and reversed delivery of two answer batches, including subsequent challenge recovery.
