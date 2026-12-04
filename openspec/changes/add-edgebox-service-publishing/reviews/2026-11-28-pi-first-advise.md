# Fresh Pi-first contract advise

> **ADVISE:** send-back
> **CONTRACT:** 56fe385f2fd1e8803c693a47c58f1e88ffccb7c8
> **CONTRACT-SHA256:** c60d6c41b312329ef042165df135be1a644968d136209fe9ff4253be40fb5e7b
> **READER:** astra-arch-review
> **SPAWN:** fresh-pi-first-advise-56fe385-2026-11-28

Fresh reader requested directly by the user. SPAWN identifies this review session, not a launcher directory. Reviewed the initially clean checkout at the contract above. The hash covers proposal.md, steer.md, design.md, tasks.md, specs/edgebox-service-publishing/spec.md, specs/identity-derived-ula/spec.md and specs/mesh-mini-apps/spec.md, in that order, each as relative path, NUL, exact bytes, NUL. The task edits are review output.

Read proposal/steer, living transport and mini-app requirements and relevant receiver/transport code before comparing the third design, deltas and both earlier reviews. This is a defensive contract review; no implementation, offensive reproduction, runtime experiment, fleet action, commit, push or delegation was performed.

## Verdict

Send back for P1–P3 below. The main architecture is substantially improved. Pi-first now follows the explicit steer. Router-local nonce issue times remove the previous publisher-clock extrapolation defect. A stable sibling lock and content-based allowlist polling answer R4 and R5. The remaining issues are specific contract inconsistencies and a conflict-evidence delivery gap, not a request to replace gossip-first or reopen approved-key admission.

## P1 — High: evidence delivery stops when conflict notices succeed

Evidence is sent on entering contention and on subsequent records of that epoch, at most once per 30 seconds (`design.md:296`, `:307`; edge delta, Ordering, copied keys and conflict, lines 220–222). Publishers are simultaneously required to stop on a valid notice. There is no independent evidence timer, acknowledgement, or resynchronization on neighbor/rejoin.

Consequently, a router can miss the finite evidence broadcasts while both publishers receive their notices and exit. Once traffic ceases, no rule causes another evidence broadcast. The missing router eventually hides its service through nonce expiry, but it has not converged to contested state. This contradicts the stated end state “contested and hidden on every router” and the loss/rejoin expectations, including design test 13. A fresh random tag fixes content deduplication; it does not schedule a retry. The transport seam explicitly describes gossip as best-effort (`crates/mjolnir-mesh/src/crdt/sync.rs:11`); finite underlying message caching is not a guarantee that late or rejoined receivers learn retained application state.

**Required:** define bounded-rate evidence dissemination independent of continuing publisher traffic (for example, periodic exchange while contention is held, with explicit clearing on a greater epoch or removal), or explicitly weaken the convergence contract and reconcile its tests and recovery semantics. Retain a precise assumption of eventual delivery; unlimited loss cannot guarantee convergence. Add a benign deterministic test where both publishers stop after their first successful notices, a third router missed all initial evidence, and connectivity subsequently recovers with no new publisher record. Assert the promised state, not merely hidden DNS. Also cover a contested router restart: memory-only state cannot preserve the latch when every evidence holder has restarted.

The local conflict classification itself is fixed: different hosts in the held epoch are checked before sequence order; the latch is symmetric as to visibility; same-host equal-order bytes have a total order. Keep those improvements.

## P2 — Medium: normative isolation rules prohibit two intended mechanisms

1. The edge delta's isolation requirement (`specs/edgebox-service-publishing/spec.md:43`) permits only accepted `EdgeServicePublish` across the LAN/backhaul boundary. Its ingest rule (`:186`) says every other outcome bridges nothing, while its ordering requirement (`:220`) requires a conflict-evidence broadcast on a contested outcome. The final sentence at :186 allows evidence rebroadcast, so the intended exception is apparent, but it is not consistently stated at the boundary. A conflict first discovered between two LAN publishers must export the independently verified pair even though the second record is not accepted as a renewal.
2. The identity-derived-ULA delta says the ingress SHALL NOT enable “any other address lookup.” Design S7 and the endpoint section explicitly allow the gossip instance's own lookup to be installed but never consulted. The pinned implementation does install it in `iroh-gossip-0.101.0/src/net.rs:184–195`. The no-dial hook prevents resolution and packets; it does not prevent installing the lookup.

**Required:** make the narrow exceptions explicit in all affected requirements: approved, verified conflict evidence may cross under its own validation rules without conferring freshness; the instance-local gossip lookup may exist, with all outgoing connect attempts rejected before lookup and no external discovery/publication. Alternatively remove those mechanisms, but then re-prove convergence and feasibility. Add a boundary test for conflict arising entirely on one service LAN and reaching a far router. Keep the test that an unapproved LAN record can circulate locally yet never crosses the bridge.

This is a wording/contract reconciliation, not evidence that Pi-first inherently exposes the mesh topic. Local topic enrollment and permission to bridge are correctly separate in this design.

## P3 — Medium: delay and batching scenarios need retention and ordering preconditions

The safety invariant is sound: an accepted answer can extend visibility only to its own router nonce's issue time plus 90 seconds. No publisher clock rate enters that bound, and suspend-aware router time resolves the prior suspend objection.

However, the unconditional examples promise more delivery tolerance than the algorithm:

- `design.md:352` drops the oldest nonce when a fifth is issued. With unanswered retries every five seconds, a nonce issued at t can be evicted at t+20, despite its nominal 90-second expiry. The delta's delayed-answer scenario (`:364–370`) and design test 17 promise t+90 freshness on delivery at t+89 without requiring that nonce still be retained.
- A valid answering record can arrive after a greater-sequence record. It is then stale and must leave the nonce outstanding without refreshing (`design.md:331`). Thus equality of expiry between prompt and delayed delivery is conditional; the unconditional property is that delay never increases the permitted expiry. Likewise two records carrying seventeen nonces do not guarantee every router refreshes if their delivery order reverses (Challenges cross APs, Many routers challenge at once).

**Required:** distinguish the unconditional safety bound from conditional successful refresh. Add “nonce still outstanding, same epoch, record classified accepted” to equality scenarios, and specify/test eviction and reordered answer batches as availability losses recovered by a later fresh challenge/answer. If 89-second acceptance or lossless batching is intended instead, change the state/retention/answer rules and limits to support it. Do not relax the 90-second safety bound. Add tests with five retry nonces before a delayed answer, and with the higher-sequence answer batch delivered first.

## Earlier R1–R5 disposition

| Prior item | Current assessment |
|---|---|
| R1 Pi-first decision | Resolved by steer First broadcast and the dedicated service-topic publisher. No pending AP-first interpretation remains. |
| R2 clock/drift | Core defect resolved: no extrapolation and no publisher time. Retention/reorder claims still need P3; keep the obligation open until reconciled. |
| R3 contention | Classification, same-host tie, stable latch and repeated notices improved; dissemination still needs P1 and the boundary exception in P2. Keep open. |
| R4 lifetime lock | Resolved as a contract: stable sibling inode, acquired before reading, held to exit, durable rename plus directory sync, explicit exhaustion and after-rename second-process test. |
| R5 revocation polling | Resolved as a contract: reopen/read every poll, same-size/same-mtime replacement detected, unreadable means empty, removal clears state and closes the local publisher connection. |

Checked only R1, R4 and R5 in the latest review-obligations section. Fresh advise and the older aggregate obligations remain open; this send-back does not certify the overall contract or authorize implementation.

## Evidence, implementation checks and human decisions

**Source evidence.** The existing meshd leased-name receive arm deliberately skips signature re-verification (`crates/mjolnir-mesh/src/bin/mjolnir-meshd.rs:1385–1403`); the HTTP signing helper binds challenge/name/port (`crates/mjolnir-hello/src/routes.rs`, `name_claim_signing_message`), and `crdt/leased_name.rs` documents the unsigned address and metadata. A separate fully signed lane is justified. `bin/meshd/transport.rs:56` rejects wildcard binds and uses the identity ULA; preserving that living requirement with an ADDED ingress requirement is appropriate. `mjolnir-node/src/main.rs` currently supplies a passive observer and persisted device identity, not this publisher.

I also checked the locally installed pinned dependency sources, rather than treating design S1–S12 as runtime proof: `iroh-gossip-0.101.0/src/proto/state.rs:249` creates topic state on local Join; `proto/plumtree.rs:507–540` forwards swarm messages before application handling; `net.rs:184–201` installs an instance-local lookup; and `iroh-1.0.0/src/endpoint.rs:1095` rejects in before_connect before proceeding. These support the distinction between open local enrollment and verified application bridging. No external-library behavior was tested in this review.

**Implementation checks, not new contradictions.** Keep the existing prerequisite tests for shared endpoint identity, no inbound publisher ALPN, current path availability/migration, membership configuration compatibility, and no-dial behavior. Fail closed if a selected publisher path cannot be established; do not let an empty path collection count as a usable source. Verify app-layer bridge output and no outbound ingress traffic with real endpoints, plus old-router forwarding in both directions. Receiver-first rollout, reserved-name suppression, exact owner-name derivation, one DNS/directory predicate and mini-app origin preservation fit the living specs. Counter exhaustion, fsync fault injection, unreadable allowlists and post-rename locks remain implementation tests owed, not reasons to reject the now-specific design choices.

**Residual policy, for the operator.** The recorded Pi-first choice permits the proposed topology, but does not itself record acceptance of every availability consequence of an open LAN topic. The design correctly leaves that question visible: unapproved clients can observe unverified local messages, occupy neighbor slots and disturb publication, but cannot obtain approval merely by joining. The application forwarder limit does not by itself rate-limit work already done in gossip before delivery; capacity limits are not a general flood-cost proof. Preserve this distinction in release acceptance. Latched conflict recovery and the per-router operator-maintained allowlist are explicit defaults awaiting any policy confirmation the operator wants. Interpreting “hidden at 90 seconds” as an upper bound is compatible with the recorded freshness objective; DNS clients may add the documented TTL. None of these decisions authorizes fleet deployment here.

Allowlist removal revokes this router's publication/projection approval, not access to an already-known IP, an established application connection, or other routers' approval. Removing approval at the sole ingress also stops new bridging there, so other routers can subsequently expire even though their allowlist files were unchanged. “Other routers are unchanged” should be read as no distributed policy write, not guaranteed continuing visibility. Finally, narrow the residual introduction (“None can show one, change a target”): a stolen approved signing key can do both; the theft bullet already acknowledges that authority.

No implementation tests were run for this docs-only review. The existing implementation-assumption gate remains owed before building on those assumptions. Review changes are confined to this file and tasks.md.
