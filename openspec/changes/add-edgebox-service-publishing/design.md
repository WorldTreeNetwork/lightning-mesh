# Design: EdgeBox service publishing over gossip

Initial protocol design for review. It settles the wire and DNS encodings, signed coverage, ordering, freshness, namespace rules and rollout. It changes no code and no living spec. Four choices need a human call; they are listed in [Human calls](#human-calls) and the first one blocks the field goal.

Fixed inputs from the steer, not reopened here: a portable service key, a stable owner-qualified address, direct gossip from the Pi, renewal every 30 seconds, hide at 90 seconds, and silence as the only stop signal.

## What the current code gives us

| Fact | Where | Consequence |
|---|---|---|
| `GossipMessage` is a postcard enum, last variant `IrohDialPublish` at discriminant 15. An unknown discriminant is a decode error, and the receive loop logs and skips it. | `crdt/gossip.rs`, `crdt/sync.rs` | A new variant at 16 is safe for old readers. Changing an existing struct is not: postcard is not self-describing. |
| `LeasedNamePublish` is applied without checking its signature. Its signature covers only challenge, name and port. Its clocks are stamped by the ingesting router. | `mjolnir-meshd.rs` receive arm, `crdt/leased_name.rs` | Emitting it from the Pi would let any gossip member forge a target. It is not reused. |
| `ServicePublishV2` binds a name to an iroh node id, first writer wins, and hides the name when that node's liveness beacon stops. | `crdt/service_apply.rs`, `dns_responder.rs` | The owner would change on migration and lose to the old Pi's first claim. The Pi would also have to emulate router liveness. It is not reused. |
| `IrohDialPublish` is the closest precedent: a client-signed text preimage, re-verified on gossip apply, memory-only, 90 s fade. | `crdt/iroh_dial.rs` | The new lane follows its shape. It differs on clocks, see [Freshness](#freshness). |
| The receive loop gets only the decoded message, not the delivering peer. | `GossipSync::run` | Receiver rules cannot depend on who forwarded a record. |
| DNS tables key on the whole string before `.mesh`. The first table that answers wins: HTTPS aliases, well-known, v2 services, leased names. | `dns_responder.rs`, meshd table setup | A new table and a reserved name pattern are needed. |
| hello.mesh uses the directory row `name` as the DNS host (`<name>.mesh`), as the Apps cache key and as the one-card-per-app key. The Services panel titles a row with `name`. | `mjolnir-hello/src/apps.rs`, `ServicesPanel.svelte`, `mesh-mini-apps` spec | The row `name` must be the owner-qualified DNS label. The friendly label travels in `txt`. |
| meshd binds its iroh endpoint only to the identity ULA on `br-mesh`. Fleet default mode is `lan`: relays off. The ULA `/64` is never exported or assigned on `br-lan`. | `meshd/transport.rs`, `identity-derived-ula` spec, `init.d/mjolnir-meshd` | A Pi on a client LAN has no path to a router's gossip endpoint today. See human call H1. |
| Router state files sit beside `/etc/mjolnir/claims.state`, on flash. | `mjolnir-meshd.rs` | Receiver ordering marks can survive a router reboot. |

## Decisions in brief

1. **New wire variant** `EdgeServicePublish` at discriminant 16, carrying the exact signed text and its signature. Existing structs are untouched.
2. **The service key signs every field that reaches DNS or the directory.** The DNS name is derived from the key and never carried.
3. **Name** is one label, `s-<16 base32 chars>.mesh`, derived from the service public key. The friendly label is signed display text only.
4. **Ordering** is `(epoch, seq)`. The epoch is a durable counter stored in the same file as the service key, so it moves with the wiki.
5. **Freshness needs no synchronized clocks.** A record renews only if it is strictly newer and arrives on time relative to the publisher's own monotonic clock. Routers hide a service 90 seconds after the last such record.
6. **Routers never originate or re-broadcast these records.** Only the publisher's 30-second cadence spreads them.
7. **Rollout** is receivers first, publisher last. No topic or ALPN change.

## Wire encoding

Append to `GossipMessage`, after `IrohDialPublish`:

```rust
EdgeServicePublish { record: EdgeServiceRecord }   // discriminant 16, pinned by test

pub struct EdgeServiceRecord {
    pub payload: String,   // the exact signed text, below
    pub sig: String,       // 128 lowercase hex chars, Ed25519 over payload bytes
}
```

The signature covers `payload.as_bytes()` exactly as carried. Receivers verify first and parse second, so no party ever re-serializes before verifying. The payload is text so the observer's JSON output shows it readably with no extra work, and so a publisher in another language can produce it.

### Signed payload, version 1

Twelve lines joined by a single `\n`. No trailing newline, no `\r`, total length at most 512 bytes.

| # | Field | Form |
|---|---|---|
| 1 | domain | the literal `mjolnir-edge-service:v1` |
| 2 | `service_key` | 64 lowercase hex chars, the Ed25519 public key that signs this payload |
| 3 | `epoch` | decimal `u64` |
| 4 | `seq` | decimal `u64`, at least 1 |
| 5 | `run_ms` | decimal `u64`, publisher monotonic milliseconds since this epoch began |
| 6 | `signed_at_ms` | decimal `u64`, publisher wall clock, Unix ms. Diagnostic only |
| 7 | `host_node_id` | 64 lowercase hex chars, the iroh endpoint id of the publishing device |
| 8 | `ip` | dotted-decimal IPv4 |
| 9 | `port` | decimal, 1 to 65535 |
| 10 | `scheme` | `http` or `https` |
| 11 | `app_path` | empty for a plain service, otherwise a mini-app entry path that passes `validate_app_marker(1, path)` |
| 12 | `label` | friendly label, see below |

Decimals have no sign, no leading zeros (except the value `0`) and no padding. The label is last so free text cannot shift a later field.

Label rules: valid UTF-8, 1 to 48 bytes, no leading or trailing space, no character below U+0020, no U+007F, none of U+200E, U+200F, U+202A to U+202E, U+2066 to U+2069. It contains no newline by construction.

Canonical check: after parsing, the receiver rebuilds the payload from the parsed fields and requires byte equality with what it received. That single check enforces every formatting rule above.

Example payload (signature omitted, values illustrative):

```
mjolnir-edge-service:v1
3b6a27bcceb6a42d62a3a8d02a6f0d73653215771de243a63ac048a18b59da29
1795910400
7
180042
1795910580311
7f3c1b0e5a9d48c2b6e1f0a37d94c8e25b1a6f09d3c7e4b8a2f5d1c06e9b3a47
10.42.7.23
8080
http

Wiki
```

### Signed coverage

Everything a router projects is inside the signature: owner key, ordering, target address, port, scheme, app marker and path, and label. `host_node_id` is signed for diagnosis and for duplicate-host detection by the publisher; it grants nothing and routers do not check it against any peer. Nothing outside the payload is trusted. The name is derived, so a record cannot claim a name it does not own.

The domain line separates this signature from `mjolnir-name-claim:v1`, `mjolnir-iroh-dial:v1` and `mjolnir-https-alias:v1`. One key may be used in all four without cross-protocol replay.

A future payload change takes a new domain line (`…:v2`). The enum variant stays the same, so a v2 payload costs no new discriminant. A v1 receiver rejects it with reason `version`.

## DNS name

```
label16 = https_label(service_key_bytes)      // existing helper: base32-lower of blake3(key)[..10]
name    = "s-" + label16                      // 18 chars, e.g. s-k3v7q2mhx4bnc6ta
fqdn    = name + ".mesh"
```

The helper and its cross-language fixtures already exist in `https_label.rs`. Reusing it means one owner key yields the same 16 characters here and in the in-flight HTTPS alias namespace (`a-<label16>.<mesh>.mesh.worldtree.network`). The `s-` prefix keeps the two visibly distinct.

The name depends only on the key. It survives a label rename, an address change, a reboot and a move to another Pi. It is never free for anyone else: no other key derives it, short of an 80-bit second preimage.

The edge name pattern is exactly `s-` followed by 16 characters from `[a-z2-7]`.

### Namespace rules

| Other namespace | Interaction |
|---|---|
| Reserved `hello`, `id` | Cannot match the pattern. Unchanged. |
| Flat v2 services and leased names (one label, `[a-z0-9-]`) | A legacy name could spell out an edge name. The pattern becomes reserved: `POST /api/name-claim`, the name-claim spool sweep, `/v0/publish`, and the gossip apply arms for `ServicePublishV2` and `LeasedNamePublish` reject a name that matches it. DNS and the directory never answer a pattern name from a legacy book, even when the edge record is hidden or absent. |
| Scoped device names `<host>.<scope4>` | Two labels. Cannot collide. |
| mDNS-style `x._proto._tcp` | Cannot collide. |
| HTTPS aliases | Different zone. Same derivation, by intent. |
| A legacy flat name equal to a friendly label (`wiki.mesh` and an edge service labelled "Wiki") | No DNS interaction. The label is never a DNS name. hello.mesh shows the address on every row. Shared short aliases stay deferred. |

One key may hold a leased name through the HTTP path and publish an edge service. The lanes are independent, and the leased lane's one-name-per-key rule does not count edge services.

Label collision: if two different keys with currently fresh records derive the same `label16`, the router hides both and logs it. The outcome depends only on the set of fresh records, so routers converge. An attacker who can do 2^80 work can hide a victim but cannot take the name.

### Two owners with the same friendly label

Nothing arbitrates labels. Two keys labelled "Wiki" produce two rows with different names and targets. Each directory row is:

| Row field | Value |
|---|---|
| `name` | `s-<label16>` |
| `ip`, `port` | from the record |
| `protocol` | the scheme (`http` or `https`), which hello.mesh already renders as a link |
| `txt.label` | the friendly label |
| `txt.owner` | short key, same form as leased rows (`short_pubkey`) |
| `txt.owner_key` | full 64-hex service key |
| `txt.host` | `host_node_id` |
| `txt.app`, `txt.path` | `v1` and the path when `app_path` is non-empty; `path` omitted when it is `/` |

Rows are additive, so `DIRECTORY_SCHEMA_VERSION` stays 1. hello.mesh changes in one place: the Services and Apps titles use `txt.label` when present, and always show `<name>.mesh` and the short owner beside it. That is what makes two "Wiki" rows distinguishable. An older hello.mesh build still works: it titles the row `s-…` and lists the label among the TXT pairs.

Because `name` stays the DNS label, the existing rules hold without change: `app_host` yields `s-….mesh`, one card per name, and one cooldown per name. The Pi application must accept the `Host: s-<label16>.mesh` header.

DNS answers for a visible service: `A` to the IPv4 address, `SRV 0 0 <port> <qname>`, and `TXT` with `label`, `owner_key`, and `app`/`path` when set. TTL stays 30 seconds. A hidden or unknown edge name is NXDOMAIN.

## Ordering

A record is newer than another for the same key when its `(epoch, seq)` is lexicographically greater. No HLC and no wall clock take part.

### Publisher side

The service identity file holds the secret key and the epoch together:

```json
{ "version": 1, "secret_key": "<64 hex>", "epoch": 1795910400 }
```

Mode 0600, rewritten by temp file, fsync and rename. Because the key and its epoch are one file, moving the wiki moves both.

- **Starting an epoch.** `epoch = max(stored_epoch + 1, wall_clock_seconds)`. The file is written and synced before the first record of that epoch is sent. `seq` restarts at 1 and `run_ms` at 0.
- **When.** At every publisher start, every 12 hours of running, and whenever the publisher detects that its monotonic clock missed time (a renewal tick more than 60 seconds late, or wall and monotonic elapsed time since the previous tick differing by more than 5 seconds).
- **Within an epoch.** Each record sent increments `seq`. `seq` lives in memory only.

The stored counter keeps the epoch increasing when the clock is wrong, which is the normal state of a Pi with no battery clock on an offline mesh. The wall-clock floor keeps it increasing when the file was restored from an older backup, provided the clock is sane. Only both failing at once can regress the epoch; see [Duplicate and regressed publishers](#duplicate-and-regressed-publishers).

### Receiver side

Per service key a router keeps a mark, `(epoch, seq)`, in `/etc/mjolnir/edge-services.state` (a new file, sibling of `claims.state`). It writes the file at once when a key's epoch changes and at most once a minute otherwise. A missing or undecodable file loads as empty.

Marks are the only durable receiver state. Records and visibility are never restored from disk: after a router restart every edge service is hidden until its next live renewal, at most 30 seconds later.

### Host migration

The operator stops the old publisher, moves the identity file and starts the wiki on the new Pi. The new publisher starts epoch `e+1` or higher, with its own `host_node_id` and address. Any delayed record from the old host carries epoch `e` or lower and is older than the mark on every router that has seen the new host. A router that sees the old record first accepts it and is corrected by the next new record, within 30 seconds.

### Duplicate and regressed publishers

The publisher subscribes to the topic like any member and watches for valid records under its own service key.

| It sees a record under its key that is | It does |
|---|---|
| older than or equal to its own latest | nothing |
| newer, with a different `host_node_id` | stops renewing, reports `owner_conflict` with that host id and epoch, and exits with a distinct status |
| newer, with its own `host_node_id` | starts a new epoch above the one seen and continues |

So when an operator forgets to stop the old Pi, the old one yields as soon as it hears the new one, and routers already prefer the new one. There is no flapping: routers always take the highest order, and the superseded publisher stops.

If the new host started with a regressed epoch (old backup and a clock behind the old epoch), routers ignore it as stale. The publisher's own projection check fails (see [Publisher behavior](#publisher-behavior)), and if the old host is still heard the conflict report names the epoch to exceed. The operator restarts with `--min-epoch <n>`. This is the only ordering case that needs a person.

## Freshness

Constants:

| Name | Value |
|---|---|
| `RENEW_INTERVAL` | 30 s |
| `HIDE_AFTER` | 90 s |
| `MAX_LAG` | 30 s |
| `EPOCH_MAX_AGE` | 12 h |

The existing lanes compare a signed wall-clock time with the router's clock. That fails here: after a reboot on an offline mesh the Pi's clock is behind by however long it was off, and the field goal is recovery after reboot. This lane uses the router's monotonic clock and the publisher's monotonic `run_ms` instead. Neither needs to be set correctly; they only need to tick at nearly the same rate for 12 hours.

For each key the router holds in memory, for the mark's epoch, `offset_min`: the smallest value of `receive_monotonic_ms − run_ms` seen in that epoch.

### Receiver algorithm

For each `EdgeServicePublish`, in this order. Any failure drops the record and changes no state.

1. `payload` is at most 512 bytes and `sig` is 128 lowercase hex chars.
2. Line 1 is the v1 domain. Otherwise reject `version`.
3. Parse the twelve lines, run the canonical check, validate each field. `ip` must be a client-LAN host: `10.42.x.y` with `y` not 0, 1 or 255 (the same rule as `acceptable_dial_ipv4`).
4. `verify_strict` the signature with `service_key` over the payload bytes.
5. Ordering: `(epoch, seq)` must be greater than the key's mark. Equal is `duplicate`, lower is `stale`. Neither changes anything, so a replay never restarts the window.
6. Capacity: a key with no mark is rejected `cap` when the router already tracks 1024 keys, after evicting hidden keys idle for more than 30 days.
7. Advance the mark and store the record as the key's current content.
8. Timeliness: let `d = now_monotonic_ms − run_ms`.
   - New epoch for this router process, or `d < offset_min`: set `offset_min = d`. The record is on time with `lag = 0`.
   - Otherwise `lag = d − offset_min`. The record is on time when `lag ≤ MAX_LAG`.
9. An on-time record sets `fresh_until = now_monotonic_ms + HIDE_AFTER − lag`. A late record leaves `fresh_until` alone.

A service is **visible** while `now_monotonic_ms < fresh_until`, its `label16` is not contested, and it is among the first 8 visible services for its target IP (lowest service key first). DNS and the directory read the same predicate, so they agree.

Step 7 comes before step 8 on purpose: a late record is still the newest statement by the owner, and advancing the mark kills every older replay.

### What this bounds

- **Stop or crash.** Renewals cease. The last on-time record expires `HIDE_AFTER` after it was signed, measured on the router. DNS TTL adds up to 30 seconds at clients.
- **Replay.** A record already seen, or older than one seen, fails step 5.
- **Delayed delivery.** A record held back by more than `MAX_LAG` relative to the best delivery in its epoch fails step 8 and extends nothing. A suffix of renewals withheld and released after the service died extends nothing.
- **Skew.** No clock offset matters. Rate drift of 100 ppm accumulates 4.3 seconds over `EPOCH_MAX_AGE`, well inside `MAX_LAG`. A laptop suspend or a stalled process forces a new epoch at the publisher.
- **Router restart.** The mark on flash rejects every replay at or below it. Records newer than the last flush, at most a minute's worth, could be replayed once each.
- **Publisher restart.** A new epoch resets the baseline. A Pi back within 90 seconds never disappears.

Residual, stated plainly: a router with no baseline for an epoch (it never saw that epoch, or it restarted) takes the first record it sees as on time. An attacker on the forwarding path who withheld records from that router can then replay them at their original spacing, and the router shows the service for as long as the withheld run lasts. The records are genuine, the target is the address the owner signed, and it works on one router at a time. Without synchronized clocks or a challenge round-trip no one-way broadcast can close this. Human call H2 covers tightening it.

## Routers do not originate these records

A router applies and projects edge records. It never broadcasts one, not on anti-entropy and not after ingest. iroh-gossip still forwards the publisher's messages hop by hop below the application layer.

This keeps the timeliness check meaningful, since every copy a router receives was sent by the publisher moments ago. It also rules out amplification, and means a late-joining or healed router learns each service within one renewal interval.

## Publisher behavior

`mjolnir-node publish --config <file>`. Listening stays as it is and originates nothing.

Configuration: bootstrap peers or tickets, identity file path, label, scheme, port, optional app path, and `address` as an IPv4 literal or `auto`. `auto` takes the source address the kernel would use toward the default gateway, re-read each tick so a new DHCP lease is picked up. A literal that is not assigned to a local interface is an error at start.

Each tick (30 seconds, and once at start):

1. Health: one TCP connect to `address:port`, 5-second timeout. On failure the tick sends nothing. Three failed ticks hide the service, the same as a crash.
2. With zero gossip neighbors the tick sends nothing and reports `disconnected`.
3. Otherwise build, sign and broadcast the next record.

A change of address, or the first neighbor after none, triggers an immediate tick. Sends are at least 5 seconds apart.

Progress events (text, or the observer's NDJSON envelope under `--json`), each claiming only what it observed:

| Event | Means |
|---|---|
| `identity` | service key, derived name, host node id, epoch |
| `neighbors` | gossip neighbor count changed |
| `health` | local service probe result |
| `sent` | a record was handed to gossip. Not delivery. |
| `projected` | this device resolved its own `s-….mesh` through its system resolver and got its own address. Proves the local gateway router accepted and projected the record. |
| `not_projected` | neighbors are up, three records were sent, and the name does not resolve |
| `owner_conflict` | see [Duplicate and regressed publishers](#duplicate-and-regressed-publishers) |

Acceptance at the opposite AP and a real client fetch are proved by the observer and the field test, not by the publisher.

The observer needs no new mode. It decodes the variant, and additionally reports for each edge record the derived name, the parsed fields and whether the signature verifies.

Key provisioning: `mjolnir-node service-key new --out <file>` creates the identity file at mode 0600 and prints the name. The publisher never creates a key implicitly, so a typo in the path cannot silently mint a new name. Migration is copying that one file after stopping the old publisher.

## Routability

Two paths must exist. The record format depends on neither.

**Pi to a gossip neighbor.** Not available today from a client LAN; see H1.

**Visitor to the Pi.** The Pi holds a `10.42.x.y` address inside the AP3000's routed `/24`, which babel carries mesh-wide. The m3000 client resolves `s-….mesh` at its own gateway and connects to that address directly. Assumptions to verify on the bench: forwarding between client `/24`s is allowed for the service port, the Pi's AP does not isolate it from routed traffic, and the Pi's firewall accepts the port. `https` is permitted in the record, but no certificate for `s-….mesh` exists, so the field test uses `http`.

## Mixed fleet and rollout

| Party | Sees `EdgeServicePublish` | Effect |
|---|---|---|
| Old meshd | decode error, logged and skipped | No DNS answer, no row. One warning per service per 30 s in its log. Still forwards at the gossip layer. |
| New meshd | verifies and projects | Full behavior. |
| Old observer | `decode_error` event | Visible, harmless. Build the observer from the same commit. |
| Old hello.mesh with new meshd | row titled `s-…` | Correct link, label only in the TXT list. They ship in one deploy, so this is brief. |

Order:

1. Land the codec, receiver, projection, pattern reservation and hello.mesh title change. No publisher exists yet, so this is inert.
2. Roll the fleet with `update-fleet.sh`. During the roll an old router can still accept a legacy claim on a pattern name; nothing resolves it on new routers, and the window closes when the roll ends.
3. Confirm the AP3000 and m3000 both run the new build. Only then start the publisher.
4. Rollback: stop the publisher and the service is gone in 90 seconds. A downgraded router ignores `edge-services.state`.

No existing struct, book file, topic id or ALPN changes.

## Threat notes

- Any member of the gossip topic can publish a service under its own key and any label. This matches the open first-release posture of the other lanes, but it is new that such a member need not be a router. A member can also fill the 1024-key table. H3 asks whether that is acceptable for the first release.
- A publisher can point its own name at any `10.42` host. It gains a link, not an identity. Routers cannot check that the publisher holds the address, because direct gossip has no TCP peer address as the HTTP path does.
- A stolen identity file is a stolen service. There is no revocation in this change.

## Assumptions

1. iroh-gossip forwards message bytes regardless of whether the forwarding node's application can decode them.
2. iroh-gossip's maximum message size admits a record of about 700 bytes.
3. No other in-flight change takes discriminant 16 first. Whichever lands second moves and re-pins.
4. `/etc/mjolnir` is writable flash on every fleet router, and one small write per service per minute at most is acceptable wear (the leased-name book already writes more often).
5. The router's `monotonic_now_ms()` and the Pi's monotonic clock both keep running across the conditions we care about; the publisher's gap detection covers suspend.
6. The Pi uses its gateway router for DNS, so the `projected` check means what it says.
7. Client-to-client forwarding across `/24`s works for the chosen port (see Routability).

## Human calls

**H1. How does a Pi on the client LAN reach a router's gossip endpoint? Blocks the field goal.** meshd listens only on its `br-mesh` ULA with relays off. Options:

- (a) meshd also binds the client gateway address (`10.42.x.1:49737`) and serves only the gossip ALPN to connections arriving there. Recommended, because it is what "the EdgeBox is a mesh peer" needs. It modifies the `identity-derived-ula` requirement that the endpoint binds only the legacy ULA, and it needs a review of what a client can reach on that socket (the tunnel and capability ALPNs must stay closed to it).
- (b) Attach the Pi to the backhaul instead of a client LAN. No router change, but not the stated topology.
- (c) A static IPv6 route on the Pi toward the router's ULA through the client bridge. No router change, unproven, and fragile.
- (d) Internet mode with relays. Fails offline.

**H2. Clock-free freshness, or a signed wall-clock window like `iroh-dial`?** This design picks clock-free because the Pi has no battery clock and must recover after reboot offline. The alternative is simpler (accept when `signed_at_ms` is within 90 seconds behind and 120 seconds ahead of the router) and closes the residual above, but requires the Pi and every router to agree on the time to within a few seconds, which needs a time source on the mesh. `signed_at_ms` is already in the signed payload, so adding the window later is a receiver-only change.

**H3. Is open publishing acceptable for the first release?** No admission step exists. If not, the smallest gate is a per-house allowlist of service keys on routers, which is a separate change.

**H4. Name shape.** `s-<16 chars>.mesh` is what visitors will see in the address bar. It is cheap to change now and frozen once fixtures and field devices exist.

## Tests

Pure codec and receiver tests (`mjolnir-mesh`, default features, time injected):

1. Golden fixture: one committed key, payload and signature, verified byte for byte; shared as JSON so another language can check it.
2. Discriminant pinned at 16; postcard round trip.
3. Old-enum decoder (the existing `mixed_fleet` pattern, extended through `IrohDialPublish`) errors on the new bytes, and the receive loop survives.
4. Each single-field mutation of a signed payload fails verification: key, epoch, seq, run_ms, host, ip, port, scheme, app path, label.
5. Non-canonical forms rejected: trailing newline, `\r\n`, leading zero, uppercase hex, 11 or 13 lines, 513 bytes, bad label characters, label of 49 bytes.
6. Name derivation matches `https_label` fixtures with the `s-` prefix; pattern matcher accepts only the exact shape.
7. Ordering: duplicate, lower seq, lower epoch, and out-of-order arrival all leave state unchanged.
8. Freshness: renew at 30 s keeps visible; no renewal hides at 90 s; a replay of the last record at 89 s does not extend; a fresh record after hiding restores the same name.
9. Lateness: a record 31 s late advances the mark and does not extend; a suffix released after the last on-time record expires extends nothing; an earlier-than-baseline record lowers the baseline.
10. Migration: old host epoch `e`, new host `e+1` with a new address and host id, delivered in both orders and interleaved; the result is the new target.
11. Receiver restart: marks reload, everything hidden, a replay at the mark is stale, the next record restores visibility. A corrupt state file loads empty.
12. Two keys with the label "Wiki": both visible, distinct names, in either arrival order and after a simulated partition and rejoin.
13. Forced `label16` collision (injected labeler, as the HTTPS alias tests do): both hidden while both fresh, survivor visible after the other expires.
14. Caps: ninth service on one IP hidden deterministically; key 1025 rejected; visible keys never evicted.
15. Address rule: `.0`, `.1`, `.255`, `10.254.x`, loopback and public addresses rejected.

Projection and namespace tests (meshd):

16. DNS `A`, `SRV`, `TXT` for a visible service; NXDOMAIN when hidden; reply under 512 bytes with a 48-byte label.
17. A legacy v2 or leased record whose name matches the pattern is rejected at each ingress and never answered, including while the edge record is hidden.
18. Directory rows carry the fields in the table above; DNS and directory agree at the 90 s boundary; a mini-app row passes `is_mini_app` and yields host `s-….mesh`.
19. `hello`, `id`, flat, scoped and mDNS-style names behave exactly as before with edge services present.

Publisher and observer tests (`mjolnir-node`, real loopback endpoints as in `tests/listen.rs`):

20. Listening originates no application record.
21. Publish to one peer: the peer receives a record that verifies; `sent` precedes any `projected`.
22. Zero peers: `disconnected`, no `sent`.
23. Health probe failure: no record that tick.
24. Restart: epoch increases and is on disk before the first send; a killed-and-restarted publisher is accepted by a receiver holding the old mark.
25. Two publishers, one key: the lower one reports `owner_conflict` and stops.
26. Three-node chain whose middle node cannot decode the variant: the far node still receives it (assumption 1).
27. Observer JSON for an edge record includes name, fields and signature validity.

Field acceptance on authorized hardware, after H1 is settled: observer on the m3000 side reports owner and record; `s-….mesh` resolves on the m3000 and is listed with the right target; a client fetch returns the Pi application's page, for a plain service and a marked mini-app; stopping the publisher hides it within 90 s plus DNS TTL; after a Pi reboot the same name returns with a higher epoch.

## Follow-ups this design creates

- The spec delta should gain requirements for the name pattern reservation, the receiver algorithm constants and the router-never-originates rule, and should name the living specs touched: `mesh-mini-apps` (title source only) and, under H1 option (a), `identity-derived-ula`.
- `docs/network-coordination/mesh-naming.md` gains a row for owner-qualified edge names.
