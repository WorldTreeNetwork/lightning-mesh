# Fresh evidence and freshness readvise

> **ADVISE:** accept
> **READER:** astra-arch-review
> **SPAWN:** fresh-evidence-readvise-c43b7d6-2026-11-28
> **CONTRACT:** c43b7d6bd8dc37a223bf169a5791e6be6ca34db0
> **CONTRACT-SHA256:** 91836ff2e0630292c7ec5b9e3d5908ccd1e40ecd7ebcd6263a9f48defa45cc23

Fresh review session requested directly by the user as the review sub-agent. SPAWN identifies this session, not a launcher directory. No subdelegation. The initially clean checkout was reviewed at the commit above. SHA256 covers the pre-review bytes of proposal.md, steer.md, design.md, tasks.md, specs/edgebox-service-publishing/spec.md, specs/identity-derived-ula/spec.md and specs/mesh-mini-apps/spec.md, in that order: each relative UTF-8 path, NUL, exact file bytes, NUL. Task edits are review output and excluded from that input hash.

This is a targeted recheck, not a claimed blind first review. Read the preceding P1–P3 findings, current proposal/steer, design, all three deltas, earlier reviews, relevant living transport/mini-app requirements and the existing transport/receive seam. No implementation or runtime experiment was performed.

## Verdict

Accept the prepared contract. P1–P3 have substantive answers and I found no remaining material design blocker. Acceptance establishes readiness for the recorded prerequisite experiments and subsequent authorized work; it does not assert that those experiments passed, that implementation exists, or that fleet actions are authorized.

## P1 — Resolved: independent evidence dissemination

Design lines 296–307 and the edge delta's Ordering requirement (line 220) now require a timer every 30 seconds while an approved key remains contested. Publisher traffic is no longer the trigger. A fresh tag avoids content deduplication, while the timer supplies the missing retry. A greater accepted epoch or key removal cancels retries. The promise explicitly depends on a retained evidence holder and eventual delivery; it does not promise delivery through unlimited loss.

Design test 13 (line 555) and the same-LAN conflict scenario (edge delta lines 546–550) exercise the decisive trace: both publishers exit, the third router missed initial evidence, connectivity recovers, and periodic evidence causes contested state without another publisher record. This asserts the latch, not merely eventual DNS expiry. The test also requires one-holder and all-holder restart cases. All holders restarting destroys volatile evidence; no persistent latch is promised. Without fresh proof the listing remains hidden. These limits are compatible with memory-only router state.

## P2 — Resolved: narrow boundary exceptions, no evidence freshness

The edge delta explicitly permits only accepted publications or router-constructed, independently verified conflict evidence for an approved key across the boundary (line 43). The ingest requirement distinguishes publication bridging from a separate evidence pair (line 186). This allows a conflict discovered entirely on one LAN to reach the far router, without exporting an unapproved or unverified LAN record. The new boundary scenario and design test 13 cover that case.

The evidence exception explicitly confers no liveness (edge delta lines 43 and 550; design line 307). Reading and classifying evidence records independently therefore means ownership/order classification only, not replaying the ordinary publication freshness side effects. This prohibition applies even if only one member of a malformed pair verifies, or an evidence record happens to list a locally outstanding nonce. Keep that distinction in implementation tests; it is already a specified requirement, not a missing design decision.

The identity-derived-ULA delta (line 5) now permits the gossip instance's private lookup while requiring rejection of every outgoing connect before lookup or packets. It still disables external discovery/publication and relays. That reconciles the recorded dependency behavior with endpoint isolation. The ADDED requirement leaves the living backhaul bind and lifecycle requirements intact.

## P3 — Resolved: safety versus successful refresh

The liveness rule requires an accepted record and a retained local nonce; a greater epoch clears old nonces. The delayed-answer scenario now expressly requires the same epoch, retained nonce, accepted classification and no later deadline (edge delta lines 364–370). Its equality claim is consequently conditional. The unconditional guarantee remains that delay cannot extend the deadline beyond the answered nonce's issue time plus 90 seconds.

The many-router scenario (lines 425–429) now says a higher-sequence batch arriving first makes the older batch stale, so its routers do not refresh. The fifth-nonce scenario (lines 552–556) explicitly refuses freshness from an evicted nonce, even before its nominal expiry. Design test 17 (line 559) requires both traces and recovery using a later retained nonce and accepted answer. Loss and reordering can reduce availability; they do not relax the safety bound. Publisher clock rate no longer enters the calculation, and the router's clock includes suspend.

## Overall readiness and prior obligations

The original ingress decision, full signed target, owner-qualified reservation, local admission/removal, single-writer identity handling, bounded volatile receiver state, equal-order rules, and explicit restart/migration behavior are now specified. Pi-first matches the recorded steer. Conflict detection precedes ordinary stale/duplicate rejection. One host's equal-order bytes have a total order; two hosts in one epoch latch contention until a greater epoch. The stable sibling lock and durable rename/directory-sync sequence answer R4; content-based polling answers R5. R2 and R3 are now answered along with P1–P3.

The separate signed lane is consistent with the existing legacy receive arm, which skips signature re-verification (`crates/mjolnir-mesh/src/bin/mjolnir-meshd.rs:1385`). Existing gossip is explicitly best-effort (`crates/mjolnir-mesh/src/crdt/sync.rs:11`), so the new retry/retention qualification matters. The mini-app delta preserves entry URL, origin, sandbox and manifest behavior while adding the label fallback. Opposite-AP application access remains a separate field assertion from local sent/accepted/projected events.

## Remaining wording and implementation checks

Some explanatory prose was not updated as thoroughly as the normative rules. Design “Delay never extends liveness” (line 374) still summarizes equality without naming eviction/reordering; read it under the explicit liveness preconditions and revised test 17. Design ingest's “Only accepted is bridged” refers to publication forwarding; the separate evidence path is defined in Ordering and the delta. The older evidence scenario's “while a publisher keeps renewing” (edge delta line 262) describes a sufficient case, not a condition on the new unconditional timer. These are editorial remnants, not competing implementation choices after the specific revised rules are applied.

Similarly, the residual introduction's “None can show one, change a target” excludes the separately acknowledged stolen approved key: that key has signing authority. Allowlist removal changes local approval, not access to a known IP or other routers' files; removing approval at the sole ingress can stop renewals elsewhere. Application-layer rate limits are not proof of bounded pre-validation gossip flood cost. Preserve these limits in operator-facing claims.

Leave the prerequisite tests open: shared endpoint identity, empty/current/changed path handling, no inbound publisher ALPN, membership compatibility and no-dial behavior must be demonstrated with the pinned dependencies before building on them. In particular, an empty path set cannot establish a usable selected publisher source. If an assumption fails, report it and reconcile the contract instead of silently changing identity or isolation. Old-router forwarding, nonce/evidence tests, lock/fsync fault cases, allowlist transitions, projection checks and authorized field acceptance are also still owed. These recorded tests are not new design blockers and have not been run by this review.

Checked Fresh advise after preparation and the answered contract-review obligations in tasks.md. All implementation, prerequisite experiment, end-to-end and field tasks remain open. No implementation, living-spec edit, commit, push, fleet action or subdelegation was performed.
