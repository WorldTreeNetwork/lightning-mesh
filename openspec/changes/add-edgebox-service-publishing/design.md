# Design: EdgeBox service publishing

Second protocol design, prepared for a fresh independent review. It answers the send-back in [`reviews/2026-11-28-advise.md`](reviews/2026-11-28-advise.md) (contract `3a67282`) under the operator's admission and freshness decisions in [`steer.md`](steer.md) (`0ab1c20`). It changes no code and no living spec. It authorizes no build, fleet rollout, allowlist write on a fleet router, or Pi reboot.

Fixed inputs from the steer, not reopened here:

- The Pi originates signed service announcements. No HTTP name claim is involved.
- The service signing key moves with the wiki. Each device keeps its own mesh identity.
- The canonical name is owner-qualified. Shared short aliases are deferred.
- Renewal every 30 seconds, hidden at 90 seconds, silence is the only stop signal.
- Only approved service keys are admitted. The wiki key is provisioned first.
- The client-LAN ingress carries service publication only. General mesh protocols stay off it.
- A recorded announcement never establishes liveness. Every router, the far AP included, keeps the service hidden until the live publisher answers that router's own fresh challenge. This works offline.

## What changed since the first design

| First design (`3a67282`) | Now | Why |
|---|---|---|
| The Pi joins the gossip topic. Human call H1 open. | The Pi opens one session to a service-only ingress on its own AP. That router verifies each record and forwards the signed bytes onto gossip unchanged. | Steer: service-only ingress. Joining gossip would expose every mesh message to a client and let it send every unverified variant. |
| Open publishing. Human call H3 open. | Per-router allowlist of service keys. | Steer: approved keys only. |
| Clock-free timeliness from the first record seen in an epoch. Human call H2 open. | Liveness is anchored to the issue time of a nonce the router itself created. | Steer: fresh offline challenge. Closes the withheld-epoch replay in finding 2. |
| Routers keep `(epoch, seq)` marks on flash. 1024-key table with 30-day eviction. | Routers keep no durable edge state. They track allowlisted keys only, at most 64. | The answered challenge carries the current order, so a restarted router needs no stored mark. Removes the persistence and capacity questions in finding 4. |
| Equal `(epoch, seq)` is a silent duplicate. | Two hosts in one epoch, or two different payloads at one order, hide the service. Both publishers are told and stop. | Finding 3. |
| New epoch every 12 hours and on clock gaps. | New epoch only at publisher start. | Drift is now bounded by re-anchoring every 10 minutes. |
| Payload carried `signed_at_ms`. | Removed. Line 11 is now the list of answered nonces. | No receiver reads wall-clock time. |
| Placeholder spec delta. | Concrete requirements in three capability deltas. | Finding 5. |

H4 (name shape) is settled as a default below. Review this ingress as a proposed interpretation: the Pi signs the application record, while the AP performs the first gossip broadcast. Confirm whether direct Pi membership in a dedicated publication gossip topic is required before accepting the transport contract. Two policy questions stay open and are listed at the end.

## Facts from the current code

| Fact | Where | Consequence |
|---|---|---|
| `GossipMessage` is a postcard enum. The last variant is `IrohDialPublish` at discriminant 15. An unknown discriminant is a decode error that the receive loop logs and skips. | `crdt/gossip.rs`, `crdt/sync.rs` | New variants at 16 and 17 are safe for old readers. Existing structs are not touched. |
| The receive loop gets the decoded message only, not the delivering peer. | `GossipSync::run` | Receiver rules cannot depend on who forwarded a message. Gossip challenges cannot be authenticated by sender. |
| meshd builds one iroh endpoint, bound to the identity ULA on `br-mesh`, and serves the tunnel, gossip and capability ALPNs on it. | `bin/meshd/transport.rs`, `mjolnir-meshd.rs` router setup, `identity-derived-ula` spec | A client-LAN device has no path to it. That endpoint stays exactly as specified. |
| The fleet firewall puts the mesh backhaul in the `lan` zone. | `deploy/openwrt/setup-wireless.sh` | Zone rules cannot tell a client from a mesh peer. The ingress must enforce its own source rule. |
| `LeasedNamePublish` is applied from gossip without a signature check. `ServicePublishV2` binds a name to a router node id and fades with router liveness. | `mjolnir-meshd.rs`, `crdt/service_apply.rs` | Neither lane is reused. |
| DNS tables key on the whole string before `.mesh`, lower-cased. A known name with no record of the asked type is NODATA. An unknown name is NXDOMAIN with SOA. | `dns_responder.rs` | A new table and a reserved single-label pattern fit the existing dispatch. |
| hello.mesh uses the directory row `name` as the DNS host, the Apps cache key and the one-card key. | `mjolnir-hello`, `mesh-mini-apps` spec | The row `name` must be the owner-qualified DNS label. The friendly label travels in `txt`. |
| The mini-app path rule has no length ceiling. | `app_marker.rs`, `mesh-mini-apps` spec | This lane sets its own ceiling so the payload stays bounded. |

## Shape

```
Pi publisher ──QUIC, ALPN mjolnir/edge-publish/1──▶ AP3000 ingress (10.42.x.1:49738)
   ▲   signed records                                  │ verify, then forward bytes unchanged
   │   ◀── challenges, verdicts, conflict notices      ▼
   │                                              gossip topic (unchanged)
   │                                                   │
   └── challenge relayed by the ingress router ◀── m3000: verifies again, issues its own nonce
```

Three message kinds exist. A **record** is signed by the service key and names the target. A **challenge** is a random nonce from one router. A record that lists a nonce is that router's proof of liveness. There is no separate proof message.

## Constants

| Name | Value | Meaning |
|---|---|---|
| `RENEW_INTERVAL` | 30 s | publisher renewal cadence |
| `HIDE_AFTER` | 90 s | visibility after the newest proven signing time |
| `CHALLENGE_TTL` | 10 s | a nonce answered later than this is ignored |
| `CHALLENGE_RETRY` | 10 s | minimum gap between challenges for one key from one router |
| `REANCHOR_INTERVAL` | 10 min | a router re-challenges a visible service this often |
| `ANCHOR_MAX_AGE` | 30 min | an anchor older than this is discarded |
| `ANSWER_WINDOW` | 1 s | publisher collects nonces this long before one answering record |
| `MAX_ANSWERS` | 8 | nonces answered by one record |
| `MAX_PAYLOAD` | 1024 bytes | signed payload size |
| `MAX_KEYS` | 64 | allowlist entries a router honors |
| `MAX_SESSIONS` | 16 | concurrent ingress sessions on one router |
| `INGRESS_PORT` | 49738/udp | one above the backhaul port, which stays 49737 |

## Client-LAN ingress

### Endpoint

meshd runs a second iroh endpoint for this purpose only.

- **Socket.** One UDP socket bound to the router's own client gateway address, `10.42.<x>.1:49738`. Never a wildcard, never an address on `br-mesh` or `mjolnir0`.
- **Protocols.** Its protocol router registers exactly one ALPN, `mjolnir/edge-publish/1`. Gossip, the tunnel ALPN and the capability ALPN are not registered on it. A handshake for any other ALPN fails. The backhaul endpoint does not register the edge ALPN.
- **Not a shared endpoint.** The review warned against varying an ALPN list by local address on one endpoint. This is a separate `Endpoint` and a separate `Router` object. Nothing is shared with the backhaul endpoint except the secret key.
- **Identity.** It uses the router's existing node key. The publisher is then configured with node ids the operator already holds in the fleet inventory, and meshd never mints a second identity. The router's node id is already public on `GET /api/node`. A derived key was considered and rejected: it buys no isolation the separate endpoint does not already give, and it adds a ticket the operator must fetch.
- **Discovery.** Relays off, no mDNS, no pkarr, no address publication. The publisher dials a known id at a known address.
- **Source rule.** After the handshake the router reads the remote address. If it is outside this router's own client `/24`, or is the gateway address itself, the router closes the connection before reading a frame. The gateway address is routed mesh-wide, so this check is what keeps a client on another AP out.
- **Lifecycle.** The endpoint exists while the gateway address is on `br-lan`. When the client subnet changes, the reconcile pass closes it and binds the new address. Sessions drop and the publisher redials. A failed bind leaves no ingress, is retried on the next pass, and never affects the backhaul endpoint.
- **Firewall.** No rule is added. The `lan` zone already accepts input. Because that zone also holds the backhaul, the source rule above is the control, and it is tested.

The `identity-derived-ula` requirement on the backhaul endpoint holds word for word. The delta for that capability is an ADDED requirement that fences the ingress off from it, not a MODIFIED paste of the existing one.

### Session

The publisher opens one bidirectional stream. Frames are a two-byte big-endian length (at most 2048) followed by a postcard `EdgeIngressFrame`. The enum is separate from `GossipMessage` and pinned by fixture.

| Direction | Frame | Content |
|---|---|---|
| Pi → router | `Record` | `payload`, `sig` |
| router → Pi | `Verdict` | `epoch`, `seq`, a code, and for `stale` the router's current order |
| router → Pi | `Challenge` | one 16-byte nonce |
| router → Pi | `Conflict` | a signed record under the same key from another host |

Rules:

1. The first frame must be a `Record` that the router accepts, within 5 seconds. Otherwise the router sends the verdict and closes.
2. A session is bound to the service key of its first record. A record for another key closes it.
3. At most one session per service key and at most `MAX_SESSIONS` in total. A new accepted session for a key replaces that key's older session. When the table is full a new connection is refused with `busy`.
4. A session with no accepted record for 120 seconds is closed.
5. The router accepts at most 10 records in any 5 seconds per session and drops the rest with verdict `rate`.

Verdict codes: `accepted`, `duplicate`, `stale`, `not_approved`, `bad_format`, `bad_signature`, `wrong_host`, `wrong_address`, `contested`, `rate`, `busy`.

### Checks before forwarding

The ingress router runs these in order. The first failure drops the record, returns its verdict and forwards nothing.

1. Frame and payload sizes.
2. Version line, canonical parse, field validation (see [Signed record](#signed-record)).
3. `service_key` is in this router's allowlist.
4. Signature.
5. `host_node_id` equals the authenticated remote endpoint id of the session.
6. `ip` equals the remote address of the session.
7. The record is strictly newer than what the router holds for the key.

A record that passes is applied locally through the same function that handles a record from gossip. Then the router broadcasts `EdgeServicePublish` carrying the same `payload` and `sig` bytes. A router never signs, edits or re-broadcasts a record at any other time. There is no anti-entropy for this lane.

Checks 5 and 6 exist only at the ingress. They stop a misconfigured publisher from announcing another device's address. They are not what protects far routers; see [Independent verification](#independent-verification).

## Admission: approved service keys

Each router reads `/etc/mjolnir/edge-service-keys`.

- **Format.** One entry per line: 64 lowercase hex characters of an Ed25519 public key, then optionally whitespace and a comment. Blank lines and lines starting with `#` are ignored.
- **Fail closed.** A missing or unreadable file means no approved keys. A malformed line is skipped and logged; other lines still count. Only the first `MAX_KEYS` valid distinct keys in file order count; later ones are logged and ignored.
- **Reload.** The router re-reads the file when its modification time or size changes, checked every 30 seconds, and on `SIGHUP`. No restart is needed.
- **Adding a key.** The router starts tracking the key and issues a challenge for it.
- **Removing a key.** On the next reload the router drops the key's record, anchor and pending nonces, hides the service at once, closes the key's ingress session and answers further records `not_approved`. Clients may hold the old DNS answer for one TTL (30 seconds).
- **Each router decides alone.** The allowlist is not gossiped. A router shows only keys in its own file. A router without the key still forwards the bytes at the gossip layer, like any message it cannot decode.

Provisioning the wiki key means placing its public key in that file on the ingress router and on every router that should show the wiki. A helper, `deploy/openwrt/edge-service-keys.sh add|remove|list`, edits the file on the routers of the selected installation by temp file and rename. Running it against the fleet is an operator action that needs its own authorization. This change provides the file contract and the helper, not the decision.

The allowlist is the whole admission control for the first release. A mesh member cannot mint a visible service, and the tracked set cannot grow past the file.

## Signed record

### Gossip variants

Appended to `GossipMessage` after `IrohDialPublish`:

```rust
EdgeServicePublish { record: EdgeServiceRecord }          // discriminant 16, pinned by test
EdgeServiceChallenge {                                    // discriminant 17, pinned by test
    service_key: [u8; 32],
    nonce: [u8; 16],
    challenger: String,   // router node id, diagnostic only
}

pub struct EdgeServiceRecord {
    pub payload: String,  // the exact signed text
    pub sig: String,      // 128 lowercase hex chars, Ed25519 over payload bytes
}
```

Receivers verify the signature over `payload.as_bytes()` as carried and parse second. Nothing re-serializes before verifying.

### Payload, version 1

Twelve lines joined by a single `\n`. No trailing newline, no `\r`, at most `MAX_PAYLOAD` bytes.

| # | Field | Form |
|---|---|---|
| 1 | domain | the literal `mjolnir-edge-service:v1` |
| 2 | `service_key` | 64 lowercase hex chars, the Ed25519 public key that signs this payload |
| 3 | `epoch` | decimal `u64` |
| 4 | `seq` | decimal `u64`, at least 1 |
| 5 | `run_ms` | decimal `u64`, publisher milliseconds since this epoch began |
| 6 | `host_node_id` | 64 lowercase hex chars, the iroh endpoint id of the publishing device |
| 7 | `ip` | dotted-decimal IPv4 |
| 8 | `port` | decimal, 1 to 65535 |
| 9 | `scheme` | `http` or `https` |
| 10 | `app_path` | empty for a plain service, otherwise a path of at most 128 bytes that passes `validate_app_marker(1, path)` |
| 11 | `answers` | empty, or 1 to 8 nonces of 32 lowercase hex chars each, joined by `,`, no repeats |
| 12 | `label` | friendly label |

Decimals have no sign, no leading zeros (except the value `0`) and no padding. The label is last so free text cannot shift a field.

Label rules: valid UTF-8, 1 to 48 bytes, no leading or trailing space, no character below U+0020, no U+007F, none of U+200E, U+200F, U+202A to U+202E, U+2066 to U+2069.

`ip` must be a client-LAN host: `10.42.x.y` with `y` not 0, 1 or 255, the same rule as `acceptable_dial_ipv4`.

Canonical check: the receiver rebuilds the payload from the parsed fields and requires byte equality with what it received. That one check enforces every formatting rule.

Everything a router projects is inside the signature. The DNS name is derived from the key and never carried, so a record cannot claim a name it does not own. The domain line separates this signature from `mjolnir-name-claim:v1`, `mjolnir-iroh-dial:v1` and `mjolnir-https-alias:v1`. A later payload format takes a new domain line and the same enum variant; a v1 receiver rejects it as `bad_format`.

### Independent verification

Every router that receives `EdgeServicePublish` from gossip repeats checks 1 to 4 and 7 of the ingress list against its own allowlist and its own state. It trusts no upstream router's verdict. Forwarding by the ingress router, by an old router or by an observer conveys nothing.

What a far router does not check is that the publisher held the address or the host id; only the ingress session can see those. Both fields are inside the signature of an approved key, so the party that can set them is the key holder the operator approved.

## Ordering, copies and equal order

A record is newer than another for the same key when its `(epoch, seq)` is lexicographically greater.

### Publisher

The service identity file holds the secret key and the epoch:

```json
{ "version": 1, "secret_key": "<64 hex>", "epoch": 1795910400 }
```

Mode 0600, rewritten by temp file, fsync and rename.

- **Single writer.** The publisher takes an exclusive non-blocking `flock` on the file and holds it for the life of the process. A second process on the same file exits with `identity_locked` before sending anything.
- **Epoch.** At every process start, `epoch = max(stored_epoch + 1, wall_clock_seconds)`, written and synced before the first record. `seq` restarts at 1 and `run_ms` at 0. `--min-epoch <n>` raises the floor for the regressed-backup case.
- **`run_ms`.** Read from a clock that keeps counting through suspend (`CLOCK_BOOTTIME` on Linux). On a platform without one, a tick that fires more than 60 seconds late restarts the epoch.
- **`seq`.** Each record sent increments it. Memory only.

### Receiver

Per approved key a router holds, in memory only: the newest record, its order, and the `host_node_id` first accepted for that epoch.

| Incoming valid record, compared with what is held | Result |
|---|---|
| greater order, same epoch, same host | replaces the record |
| greater epoch | replaces the record, sets the epoch host, clears the anchor and visibility until the new epoch is anchored |
| same order, identical bytes | `duplicate`, no change |
| lower order, same host or older epoch | `stale`, no change |
| same order, different bytes | key becomes **contested** |
| same epoch, different host, any `seq` | key becomes **contested** |

A contested key is hidden. It stays contested until 90 seconds pass with no contesting record, or a record with a greater epoch is accepted. The outcome depends only on which hosts were heard for the epoch in the last 90 seconds, so routers that hear the same traffic agree whatever the arrival order.

### Copied identity files

Migration is: stop the old publisher, copy the identity file, start the new one. The new process takes a greater epoch and every router prefers it. A delayed record from the old host is `stale`.

If the operator leaves the old publisher running:

- **Different epochs.** Routers take the greater. The router serving the older publisher sends it a `Conflict` frame with the newer signed record. The publisher verifies the signature itself, reports `owner_conflict` with the other host id and epoch, and exits with a distinct status.
- **Same epoch.** This happens when two copies start in the same second, or both lack a clock and share a stored epoch. Routers that hear both mark the key contested and hide it. Each ingress router sends its publisher a `Conflict`. Both publishers exit. The service stays hidden until the operator starts exactly one, which takes a greater epoch.

A publisher exits on a verified `Conflict` whose epoch is greater than or equal to its own and whose host differs. It ignores any other.

During a partition each side shows the publisher it can hear. On rejoin the rules above apply. Exclusive ownership therefore requires stopping the old publisher; the protocol detects the mistake and fails closed, it does not pick a winner between two live hosts in one epoch.

A regressed epoch (old backup and a clock behind) gets verdict `stale` with the router's current order. The publisher reports it and the operator restarts with `--min-epoch`.

## Liveness

### Rule

A router shows a service only on evidence that the key holder signed after a moment the router itself chose. It never uses the time a message arrived, and it never uses wall-clock time.

Per key the router holds, in memory only:

- up to two outstanding nonces, each with `issued_ms`, the router's monotonic time when it created the nonce;
- up to four **anchor candidates** for the current epoch, each `(offset_ms, obtained_ms)`;
- `fresh_until_ms`.

All arithmetic is in `i128`, so no `u64` input can overflow and a negative offset is ordinary. The router's clock is its process monotonic clock.

### Challenge

A router creates a 128-bit random nonce and issues a challenge for a key when any of these hold, and at most once per `CHALLENGE_RETRY` per key:

- at startup, and when the key is added to the allowlist, once gossip has a neighbor or the key has a local session;
- it accepts a record whose epoch has no anchor;
- the newest anchor candidate is older than `REANCHOR_INTERVAL` and records are still arriving.

It does not challenge a contested key. A nonce expires `CHALLENGE_TTL` after issue.

### Transport across APs

- The challenger broadcasts `EdgeServiceChallenge` on the existing gossip topic. If it holds the key's ingress session it also writes a `Challenge` frame there directly.
- A router that receives the gossip message and holds a session for that `service_key` writes a `Challenge` frame to it. It forwards at most 8 per second per session, queues at most 32 and drops the rest. Other routers ignore the message.
- The publisher collects nonces for `ANSWER_WINDOW`, then sends one normal record with up to `MAX_ANSWERS` of them in line 11. It holds at most 64 pending nonces and drops new arrivals beyond that. It answers only while its last health probe passed. Answering records are at least 1 second apart.
- The record returns by the ordinary path: session, ingress checks, gossip. Every router treats it as a renewal. The router that issued a listed nonce also gets an anchor from it.

No new socket, ALPN or topic is used between routers. A dropped challenge or answer is recovered by the retry. Challenges are unsigned: the receive loop cannot attribute a gossip message to a peer, and a forged challenge only makes the publisher send one more ordinary record.

### Anchor

When a router accepts a record of epoch `E` that lists one of its unexpired nonces issued at `issued_ms`:

```
candidate = issued_ms − run_ms
```

The nonce could not be known before `issued_ms`, so the record was signed at or after it. The candidate is therefore a lower bound on the true offset between the router's clock and the publisher's run clock. The router stores the candidate with the current time and deletes the nonce. The **anchor** is the greatest candidate for epoch `E` that is younger than `ANCHOR_MAX_AGE`. With none, the service is hidden.

### Renewal

For every accepted record of the anchored epoch:

```
signed_no_earlier_than = anchor + run_ms
fresh_until_ms = max(fresh_until_ms, min(signed_no_earlier_than, now_ms) + HIDE_AFTER)
```

A service is **visible** while all of these hold: its key is approved, a record is held, the anchor is for that record's epoch, `now_ms < fresh_until_ms`, the key is not contested, and its DNS label is not contested. DNS and the directory read this one predicate.

### What this guarantees

- **A recording shows nothing.** A router with no anchor for an epoch shows nothing, however many genuine records it is fed and whatever their spacing. This covers a router that just started, a router that missed the epoch, and several such routers fed the same recording.
- **Delay never extends liveness.** `fresh_until_ms` is a function of the nonce issue time and signed `run_ms` values. Delivering a record later, replaying it, or withholding an answer and releasing it within the TTL yields the same value as prompt delivery. Releasing it after the TTL yields nothing.
- **Bound.** A service is hidden no later than 90 seconds after the publisher's last signature, plus clock-rate error accumulated since the anchor was taken. At 500 ppm over `ANCHOR_MAX_AGE` that is under 1 second. Clients add up to one DNS TTL, 30 seconds.
- **Cost of a slow answer.** If the answer was signed `d` after the nonce was issued, the router hides the service `d` early. `d` is at most `CHALLENGE_TTL`, normally about a second, and the next re-anchor can only tighten it.
- **Router restart.** Everything is forgotten. The service is hidden until the router's own challenge is answered, normally a few seconds after gossip connects. The answering record is the publisher's newest, so every replay of an earlier record is then `stale`. No stored mark is needed.
- **Publisher restart.** New epoch, so each router hides the service until it has anchored the new epoch. That is a gap of a few seconds at each router. It is the price of never extending an old epoch's liveness to a new epoch's target.
- **Stop or crash.** Renewals and answers cease. Each router hides the service at its `fresh_until_ms`.

Residuals, stated plainly:

- The key holder can pre-sign records with future `run_ms`. The clamp to `now_ms` limits what they gain, and the key holder is the approved party.
- A gossip member that replays a genuine other-host record of the current epoch can keep a key contested, and one that floods challenges can crowd out real ones. Both hide a service. Neither shows one. A hostile mesh member can already disrupt the mesh by other means; hardening that is outside this change.
- A stolen identity file is a stolen service until the operator removes the key from the allowlists.

## Bounded state

| State | Bound | When full |
|---|---|---|
| Tracked keys per router | allowlist, first 64 | later entries ignored and logged |
| Records per key | 1 | replaced by order |
| Outstanding nonces per key | 2 | oldest replaced |
| Anchor candidates per key | 4 | oldest replaced |
| Ingress sessions per router | 16, one per key | new connection refused `busy` |
| Records per session | 10 per 5 s | dropped with `rate` |
| Challenges forwarded per session | 8 per s, queue 32 | dropped |
| Pending nonces at the publisher | 64 | new arrivals dropped |

Nothing in this lane is written to router flash except the operator's allowlist. Every drop is counted and logged with the key and a reason code. Every overflow is recovered by the next challenge retry or renewal. Routers with the same allowlist and the same traffic reach the same visible set; a router at a limit is an availability loss on that router, not a divergent answer.

## Name and namespace

### DNS shape

```
label16 = https_label(service_key_bytes)      // existing helper: base32-lower of blake3(key)[..10]
name    = "s-" + label16                      // 18 chars, e.g. s-k3v7q2mhx4bnc6ta
fqdn    = name + ".mesh"
```

This is the chosen default for the open name-shape call. Reasons:

- **Stable.** It depends only on the key. It survives a rename, an address change, a reboot and a move to another Pi.
- **One label.** The DNS tables and hello.mesh both key on the single string before `.mesh`. A two-label form such as `wiki.<owner>.mesh` would collide in shape with scoped device names.
- **No label in the name.** A form such as `wiki-<owner>.mesh` would change when the wiki is renamed and would put unreviewed free text into DNS.
- **Existing derivation.** `https_label` and its cross-language fixtures exist. One key yields the same 16 characters here and in the HTTPS alias zone; the `s-` prefix keeps the two apart.
- **Readable enough.** Visitors arrive through hello.mesh, which shows the friendly label with the name beside it.

The shape is frozen once fixtures and field devices exist. The cost is an opaque address bar. Shared short aliases remain deferred.

### Reservation

The edge pattern is exactly `s-` followed by 16 characters from `[a-z2-7]`, matched after the responder's lower-casing.

- **New legacy claims are refused.** `POST /api/name-claim`, the name-claim spool sweep, `POST /v0/publish`, `mjolnir-meshd publish`, and the gossip apply arms for `ServicePublishV2` and `LeasedNamePublish` reject a name that matches the pattern, with reason `reserved`.
- **Existing legacy entries are suppressed, not grandfathered.** A matching entry already in a legacy book is left on disk and is never answered in DNS or listed in the directory. Grandfathering would let a legacy entry sit on a name a service key derives.
- **No fall-through.** A pattern name is answered from the edge table only. Visible: `A`, `SRV 0 0 <port> <qname>` and `TXT` are answered, any other type is NODATA. Hidden, unapproved or unknown: NXDOMAIN with SOA for every type. TTL stays 30 seconds.
- **Other namespaces.** `hello`, `id`, flat names that do not match, scoped two-label names, mDNS-style names and HTTPS aliases behave as before. A legacy `wiki.mesh` and an edge service labelled “Wiki” do not interact; the label is never a DNS name.
- **Operator consequence.** After upgrade no one can claim an 18-character name of that exact shape through a legacy path. No such name is expected in the fleet; the rollout checks before upgrading.
- **Label contention.** If two approved keys with held records derive the same `label16`, both are hidden and logged. An 80-bit collision among at most 64 operator-approved keys is not expected; the rule exists so the answer is deterministic.

One key may hold a leased name through the HTTP path and publish an edge service. The lanes are independent.

## Projection

| Directory row field | Value |
|---|---|
| `name` | `s-<label16>` |
| `ip`, `port` | from the record |
| `protocol` | the scheme |
| `txt.label` | the friendly label |
| `txt.owner` | short key, same form as leased rows |
| `txt.owner_key` | full 64-hex service key |
| `txt.host` | `host_node_id` |
| `txt.app`, `txt.path` | `v1` and the path when `app_path` is non-empty; `path` omitted when it is `/` |

Rows are additive, so `DIRECTORY_SCHEMA_VERSION` stays 1. DNS `TXT` carries `label`, `owner_key`, and `app`/`path` when set.

hello.mesh changes in one place. For a row whose name matches the edge pattern, the Services title and the Apps tile fallback use `txt.label`; the name `s-….mesh` is shown beside it as text. A `label` key on any other row is ignored, so a legacy publisher cannot retitle itself. A manifest name still wins for an app tile. Two keys labelled “Wiki” are two rows with different names and targets.

Because `name` stays the DNS label, cooldown, one card per name and entry host derivation are unchanged. The Pi application must accept the header `Host: s-<label16>.mesh`. `https` is allowed in the record, but no certificate for `s-….mesh` exists, so the field test uses `http`.

## Publisher

`mjolnir-node publish --config <file>`. `listen` stays as it is and originates nothing. The publisher does not join the gossip topic.

Configuration: identity file path, label, scheme, port, optional app path, `address` (an IPv4 literal or `auto`), and `ingress`, a list of router node ids. The publisher dials each listed id at the current default gateway address, port 49738, and uses the first that completes the handshake. `auto` takes the source address the kernel would use toward the default gateway, re-read each tick.

Each tick (30 seconds, and once at start):

1. Health: one TCP connect to `address:port`, 5-second timeout. On failure the tick sends nothing and challenges go unanswered.
2. With no session the tick sends nothing, reports `disconnected` and redials with backoff from 1 to 30 seconds.
3. Otherwise build, sign and send the next record.

Progress events (text, or the observer's NDJSON envelope under `--json`), each claiming only what was observed:

| Event | Means |
|---|---|
| `identity` | service key, derived name, host node id, epoch |
| `session` | connected to which router, or disconnected |
| `health` | local service probe result |
| `sent` | a record was written to the session. Not acceptance. |
| `verdict` | the ingress router's code for that record |
| `challenged` | nonces received and answered |
| `projected` | this device resolved its own `s-….mesh` at its gateway and got its own address |
| `not_projected` | three records were accepted and the name still does not resolve |
| `owner_conflict` | a verified conflicting record; the publisher exits |

`verdict accepted` proves the local router verified and forwarded. `projected` proves the local router also anchored and shows it. Neither proves the far AP; the field test does.

Key provisioning on the Pi: `mjolnir-node service-key new --out <file>` creates the identity file at mode 0600 and prints the public key and name. `mjolnir-node service-key show --in <file>` prints them again. The publisher never creates a key implicitly.

The observer needs no new mode. It decodes both variants and reports, for a record, the derived name, parsed fields and signature validity. It runs where it can already join gossip. This change gives it no client-LAN path.

Routers log each edge decision as a structured event with the key, the event (`accepted`, `rejected`, `challenged`, `anchored`, `hidden`, `contested`) and a reason code, so the far AP's state is diagnosable from its own log.

## Routability

**Pi to ingress.** The Pi sends UDP to its own default gateway on port 49738. Nothing is routed.

**Visitor to the Pi.** The Pi holds a `10.42.x.y` address inside the AP3000's routed `/24`, which babel carries mesh-wide. The m3000 client resolves `s-….mesh` at its own gateway and connects directly. To verify on the bench: forwarding between client `/24`s is allowed for the service port, the AP does not isolate the Pi from routed traffic, and the Pi's firewall accepts the port.

## Mixed fleet and rollout

| Party | Sees variant 16 or 17 | Effect |
|---|---|---|
| Old meshd | decode error, logged and skipped | No DNS answer, no row, no ingress, no reservation. Still forwards at the gossip layer. |
| New meshd, key not approved | verifies up to the allowlist, then drops | Name is NXDOMAIN. Pattern is reserved. |
| New meshd, key approved | full behavior | |
| Old observer | `decode_error` event | Harmless. Build the observer from the same commit. |
| Old hello.mesh with new meshd | row titled `s-…` | Correct link; label only in the TXT list. |

Order, each fleet step subject to separate operator authorization:

1. Land the codec, receiver, ingress, projection, reservation and hello.mesh title change. With an empty allowlist the lane is inert apart from the reservation.
2. Before upgrading, list existing names that match the edge pattern on each router. Expect none; stop and report if any exist.
3. Upgrade routers with the existing health-gated rollout. During the roll an old router can still accept a legacy claim on a pattern name; new routers never answer it.
4. Provision the wiki public key on the AP3000, the m3000 and any other router that should show it.
5. Confirm both routers run the new build and list the key. Only then start the publisher.

Rollback:

- Stopping the publisher hides the service within 90 seconds. It does not lift the reservation.
- Removing the key hides the service on that router at the next reload.
- A downgraded router loses the ingress, the lane and the reservation. It again accepts and answers legacy names of the pattern shape, and it ignores the allowlist file. Upgraded routers keep refusing them. A fleet left mixed can therefore answer such a name differently per router until the fleet is uniform again.

No existing struct, book file, topic id or backhaul ALPN changes.

## Assumptions to confirm in implementation

1. iroh-gossip forwards message bytes whether or not the forwarding node's application can decode them. Tested in both directions, since challenges travel toward the ingress and records away from it.
2. iroh-gossip's maximum message size admits a record of about 1300 bytes.
3. No other in-flight change takes discriminants 16 and 17 first. Whichever lands second moves and re-pins.
4. Two iroh endpoints in one process can share a secret key while bound to different sockets with different protocol routers. If not, the ingress takes a key derived from the node secret and the publisher config lists that id instead; nothing else changes.
5. The accept path exposes the remote socket address and the remote endpoint id.
6. The Pi uses its gateway router for DNS, so `projected` means what it says.
7. Client-to-client forwarding across `/24`s works for the chosen port.

## Tests

Codec and receiver (`mjolnir-mesh`, default features, time injected):

1. Golden fixture: one committed key, payload and signature, verified byte for byte and shared as JSON.
2. Discriminants pinned at 16 and 17; postcard round trip; `EdgeIngressFrame` fixture.
3. Old-enum decoder errors on both new variants and the receive loop survives.
4. Each single-field mutation fails verification, including `answers`.
5. Non-canonical forms rejected: trailing newline, `\r\n`, leading zero, uppercase hex, 11 or 13 lines, 1025 bytes, bad label characters, 49-byte label, 129-byte path, 9 answers, repeated nonce.
6. Name derivation matches `https_label` fixtures with the `s-` prefix; the pattern matcher accepts only the exact shape, in any input case.
7. Allowlist: unapproved key rejected before signature work; missing file; malformed line skipped; entry 65 ignored; add takes effect on reload; remove hides at once and closes the session.
8. Ordering table: every row, in both arrival orders.
9. No anchor, no visibility: a full recorded run at original spacing, fed to a fresh receiver, to a receiver that missed the epoch, and to three fresh receivers at once.
10. Anchor: answered nonce makes the service visible; unknown nonce, expired nonce and another router's nonce do not; a nonce cannot be used twice.
11. Delay: the same answering record delivered at 0, 5 and 9 seconds gives the same `fresh_until_ms`; at 11 seconds it gives none.
12. Renewal: 30-second renewals stay visible; none hides at 90 seconds after the proven signing time; the last record replayed at 89 seconds changes nothing; a renewal withheld 60 seconds does not extend past its own signing time plus 90.
13. Arithmetic: router clock below `run_ms` (late join, negative offset); `run_ms` at `u64::MAX`; `run_ms` ahead of the anchor clamps to now.
14. Anchor age: re-challenge at 10 minutes; hidden at 30 minutes with no fresh candidate; greatest candidate wins.
15. Epoch change: hidden until the new epoch is anchored; an old-epoch record afterwards is stale.
16. Receiver restart: nothing visible, challenge issued, visible after the answer, earlier records then stale.
17. Contested: two hosts in one epoch in both orders and interleaved; same order with different bytes; clears 90 seconds after the last contesting record; clears on a greater epoch; survives partition and rejoin.
18. Two keys labelled “Wiki”: both visible with distinct names in either order.
19. Forced `label16` collision with an injected labeler: both hidden.
20. Bounds: third nonce replaces the oldest; fifth candidate replaces the oldest.

Ingress (meshd, real loopback endpoints):

21. The ingress endpoint refuses the gossip, tunnel and capability ALPNs. The backhaul endpoint refuses the edge ALPN. The backhaul bind set is unchanged with the ingress running.
22. A remote outside the client `/24` is closed before any frame is read.
23. `wrong_host`, `wrong_address`, `not_approved`, `bad_signature`, `stale`, `rate` and `busy` each return their verdict and broadcast nothing.
24. An accepted record is broadcast with identical bytes, once.
25. A gossip challenge for a key with a session reaches the publisher; for a key without one it is ignored; the forward limit drops the excess.
26. Gateway address change closes and rebinds; bind failure leaves the backhaul endpoint untouched.
27. A conflicting record from another host produces a `Conflict` frame.

Projection and namespace (meshd, hello):

28. DNS `A`, `SRV`, `TXT` for a visible service; NODATA for `AAAA`; NXDOMAIN for every type when hidden; mixed-case query.
29. A legacy name matching the pattern is refused at each ingress with `reserved`; a restored legacy entry of that shape is never answered or listed, with and without an edge record.
30. Directory rows carry the table's fields; DNS and directory agree at the 90-second boundary; a mini-app row passes `is_mini_app`.
31. `hello`, `id`, flat, scoped and mDNS-style names behave as before with edge services present.
32. hello.mesh titles an edge row by `txt.label` with the name beside it, and ignores `label` on a non-edge row.

Publisher and observer (`mjolnir-node`):

33. `listen` originates nothing and opens no ingress session.
34. Publish to one ingress: `sent` precedes `verdict`; `verdict` precedes `projected`.
35. No session: `disconnected`, no `sent`. Health failure: no record and no answer.
36. Restart: epoch increases and is on disk before the first send.
37. Second process on one identity file exits `identity_locked`.
38. Two publishers with one key, different and equal epochs: `owner_conflict` on the right ones; an unverifiable `Conflict` is ignored.
39. Nonce batching: nine nonces in one window produce two records.
40. Three-router chain whose middle node cannot decode the variants: the record reaches the far node and the far node's challenge reaches the publisher.
41. Observer JSON for a record includes name, fields and signature validity.

Field acceptance on authorized hardware: the wiki key is listed on both routers; the publisher on the Pi behind the AP3000 reports `projected`; a client on the m3000 resolves `s-….mesh`, sees the row with the right target and fetches the Pi application's page, for a plain service and a marked mini-app; the m3000 log shows its own challenge answered; restarting meshd on the m3000 hides the service until a new answer; stopping the publisher hides it within 90 seconds plus DNS TTL; after a Pi reboot the same name returns with a greater epoch; removing the key on the m3000 hides it there only.

## Open policy questions

Neither blocks review. Both have a default in this design.

1. **Who may approve a service key, and how does approval reach routers?** Default: the operator, by a per-router file placed with the existing deploy tooling. A gossiped, owner-signed allowlist would remove the per-router step and is a separate change.
2. **Is fail-closed right for a copied key in one epoch?** Default: hide the service and stop both publishers until the operator starts one. The alternative is a deterministic winner, which keeps the service up but can settle on the host the operator meant to retire.

## Follow-ups outside this change

- `docs/network-coordination/mesh-naming.md` gains a row for owner-qualified edge names at fold.
- Shared short aliases, revocation beyond allowlist removal, and a gossiped allowlist.
