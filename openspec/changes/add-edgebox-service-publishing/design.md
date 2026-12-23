# Design: EdgeBox service publishing

Third protocol design, prepared for a fresh independent review. It applies the operator's transport decision in [`steer.md`](steer.md) (`47572a7`, “First broadcast”) and answers R1 to R5 of [`reviews/2026-11-28-readvise.md`](reviews/2026-11-28-readvise.md) (contract `ca11f22`). The first review is [`reviews/2026-11-28-advise.md`](reviews/2026-11-28-advise.md). This document changes no code and no living spec. It authorizes no build, fleet rollout, allowlist write on a fleet router, or Pi reboot. It has not been accepted by a reviewer.

Fixed inputs from the steer, not reopened here:

- The Pi originates signed service announcements and makes the first gossip broadcast, on an isolated service-only gossip topic.
- The ingress AP verifies the service key's approval and the announcement before it bridges the announcement onto the backhaul. General mesh gossip stays off the client LAN.
- The service signing key moves with the wiki. Each device keeps its own mesh identity.
- The canonical name is owner-qualified. Shared short aliases are deferred.
- Renewal every 30 seconds, hidden at 90 seconds, silence is the only stop signal.
- Only approved service keys are admitted. The wiki key is provisioned first.
- A recorded announcement never establishes liveness. Every router, the far AP included, keeps the service hidden until the live publisher answers that router's own fresh challenge. This works offline.

## What changed since the second design

| Second design (`ca11f22`) | Now | Why |
|---|---|---|
| The Pi opens a private session to the AP, and the AP makes the first gossip broadcast. | The Pi joins a service-only gossip topic and broadcasts there. The AP is a member of that topic, verifies, and bridges to the backhaul topic. | Steer `47572a7`. R1. |
| Session frames carry records, verdicts, challenges and conflict notices. | One small message enum on the service topic. The router's replies use neighbor-scope broadcast, which is not forwarded and names its sender. | There is no session in gossip. |
| Liveness from an anchor: nonce issue time minus the publisher's signed `run_ms`, extrapolated across later records. | Liveness only from answered nonces: `fresh_until = nonce issue time + 90 s`, on the router's own clock. A record that lists none of the router's nonces refreshes nothing. | R2. No publisher clock is read, so no clock-rate assumption exists. |
| Payload carried `run_ms`. Anchor candidates, re-anchor interval, anchor age, 10-second answer limit. | All removed. | Nothing reads them. |
| Order check ran before conflict detection. Contention timed out after 90 seconds. | Conflict classification runs after authentication and before the stale and duplicate filter. Two hosts in one epoch latch contention until a greater epoch. Routers exchange the two signed records as evidence. | R3. |
| Equal order with different bytes was a conflict. | Equal `(epoch, seq)` from one host is ordered by payload bytes. | R3. One host is not an ownership dispute, and a total order converges in any arrival order. |
| The publisher locked the identity file that it then replaced. | A sibling lock file that is never replaced, taken before the identity is read. The epoch write syncs the file and its directory. | R4. |
| Allowlist reload on a changed modification time or size. | The file content is re-read and compared on every poll. | R5. |

## Facts from the current code

| Fact | Where | Consequence |
|---|---|---|
| `GossipMessage` is a postcard enum. The last variant is `IrohDialPublish` at discriminant 15. An unknown discriminant is a decode error that the receive loop logs and skips. | `crdt/gossip.rs`, `crdt/sync.rs` | New variants at 16, 17 and 18 are safe for old readers. Existing structs are not touched. |
| The backhaul receive seam returns message bytes only. | `GossipTransport::recv`, `GossipSync::run` | Rules for records from the backhaul cannot depend on who forwarded them. The service topic uses its own receive loop, which does see the forwarder. |
| meshd builds one iroh endpoint, bound to the identity ULA on `br-mesh`, and serves the tunnel, gossip (`/iroh-gossip/1`) and capability ALPNs on it. The mesh topic is `blake3("mjolnir/mesh/crdt/v0")`. | `bin/meshd/transport.rs`, `mjolnir-meshd.rs` | A client-LAN device has no path to it. That endpoint stays exactly as specified. |
| The fleet firewall puts the mesh backhaul in the `lan` zone. | `deploy/openwrt/setup-wireless.sh` | Zone rules cannot tell a client from a mesh peer. The ingress enforces its own source rule. |
| `LeasedNamePublish` is applied from gossip without a signature check. `ServicePublishV2` binds a name to a router node id and fades with router liveness. | `mjolnir-meshd.rs`, `crdt/service_apply.rs` | Neither lane is reused. |
| DNS tables key on the whole string before `.mesh`, lower-cased. A known name with no record of the asked type is NODATA. An unknown name is NXDOMAIN with SOA. | `dns_responder.rs` | A new table and a reserved single-label pattern fit the existing dispatch. |
| hello.mesh uses the directory row `name` as the DNS host, the Apps cache key and the one-card key. | `mjolnir-hello`, `mesh-mini-apps` spec | The row `name` must be the owner-qualified DNS label. The friendly label travels in `txt`. |
| The mini-app path rule has no length ceiling. | `app_marker.rs`, `mesh-mini-apps` spec | This lane sets its own ceiling so the payload stays bounded. |

## Three roles

The protocol keeps three things apart. No rule may substitute one for another.

| Role | What it is | How a router knows it | Authority |
|---|---|---|---|
| **Publisher** | The device that runs `mjolnir-node publish`. | The signed `host_node_id`. At the ingress it must also be a direct, authenticated topic neighbor. | Owns the record through the service key. |
| **Forwarder** | Whoever delivered a message: `delivered_from` on the service topic, any router or gossip relay on the backhaul. | The QUIC peer identity on the service topic. Unknown on the backhaul. | None. Used for rate limits and logs only. |
| **Target** | Where the service listens: the signed `ip` and `port`. | Inside the signature. | None of its own. In this release the target address must equal the publisher's observed address. |

A record delivered by a forwarder other than its publisher is still judged on the publisher and the signature. A router that bridges a record is a forwarder.

## Shape

```
client LAN of the AP3000                                   backhaul (unchanged endpoint)
┌──────────────────────────────────────────────┐
│ service topic  blake3("mjolnir/edge-service/v1")          mesh topic (unchanged)
│ ALPN mjolnir/edge-gossip/1, 10.42.x.1:49738  │
│                                              │
│ Pi publisher ── Record (swarm broadcast) ──▶ AP3000 ── verify, then bridge bytes ──▶ EdgeServicePublish ──▶ m3000
│      ▲                                       │                                                              │
│      └── Challenge, Verdict, Conflict ◀──────┤◀───────────────── EdgeServiceChallenge ◀─────────────────────┘
│          (neighbor scope, from the AP)       │                   (m3000's own nonce)
└──────────────────────────────────────────────┘
```

The AP3000 runs two gossip instances that share no state. The only path between them is the bridge function in meshd.

## Constants

| Name | Value | Meaning |
|---|---|---|
| `RENEW_INTERVAL` | 30 s | publisher renewal cadence |
| `HIDE_AFTER` | 90 s | visibility after the issue time of the newest answered nonce |
| `CHALLENGE_INTERVAL` | 30 s | a router issues a nonce this often for an active key |
| `CHALLENGE_RETRY` | 5 s | re-issue gap while the newest nonce is unanswered; also the minimum gap between any two nonces for one key |
| `ACTIVE_WINDOW` | 90 s | a key is active this long after its last authenticated record |
| `MAX_NONCES` | 4 | outstanding nonces a router keeps per key |
| `ANSWER_WINDOW` | 1 s | a pending nonce waits this long before the publisher sends an early record |
| `MIN_RECORD_GAP` | 2 s | minimum gap between two records from one publisher |
| `MAX_ANSWERS` | 16 | nonces answered by one record |
| `MAX_PAYLOAD` | 1024 bytes | signed payload size |
| `MAX_KEYS` | 64 | allowlist entries a router honors |
| `MAX_NEIGHBORS` | 32 | connections on one router's service ingress |
| `EDGE_MAX_MESSAGE` | 2048 bytes | gossip message size limit on the service topic |
| `EVIDENCE_INTERVAL` | 30 s | minimum gap between conflict-evidence broadcasts per key per router |
| `INGRESS_PORT` | 49738/udp | one above the backhaul port, which stays 49737 |

## Service topic

### What was checked in the pinned sources

The workspace pins `iroh 1.0.0` and `iroh-gossip 0.101.0` (`Cargo.lock`). These were read, not assumed. Each one is also an integration test in [Tests](#tests).

| # | Finding | Source | Use |
|---|---|---|---|
| S1 | Each `Gossip::builder().spawn(endpoint)` creates its own actor with its own protocol state, peer map, topic map, dialer and address lookup. There is no process-wide state. | `iroh-gossip` `net.rs`, `Builder::spawn`, `Actor::new` | Two instances in meshd share nothing. |
| S2 | A gossip instance does not accept connections. The application hands it connections through `handle_connection` after checking the ALPN. The ALPN is settable with `Builder::alpn`. | `net.rs`, `Gossip` docs, `Builder::alpn` | The service instance gets its own ALPN and its own accept path. |
| S3 | Topic state is created only by a local `Join` command. A received message for a topic with no local state is dropped without a reply and without creating state. | `proto/state.rs`, `State::handle` | A LAN peer cannot subscribe the router to a topic, and a mesh-topic frame sent to the service instance goes nowhere. |
| S4 | A received message carries `delivered_from`, the authenticated neighbor that delivered it, and a `scope`. The docs state that `delivered_from` is not the author. | `api.rs`, `Message` | Forwarder and publisher stay distinct. |
| S5 | `broadcast_neighbors` sends to direct neighbors only. Receivers see `DeliveryScope::Neighbors` and do not forward it. | `api.rs`, `proto/plumtree.rs` (`next_round` is `None` for `Neighbors`) | A neighbor-scope message names its real sender. Router replies use it. |
| S6 | A swarm-scope message is pushed on to the receiver's other neighbors inside the gossip layer, before the application sees it. There is no validation hook. | `proto/plumtree.rs`, `on_gossip` → `eager_push` | Unverified bytes do spread inside one AP's client-LAN swarm. See [Residuals](#residuals). They cannot cross to the backhaul, by S1. |
| S7 | Peer data carried in `Join`, `ForwardJoin` and `Shuffle` is written into an address lookup that `spawn` adds to the endpoint unconditionally. The actor dials on its own when it must send to a peer it has no connection to. | `net.rs`, `OutEvent::PeerData`, `OutEvent::SendMessage`; `net/address_lookup.rs` | **A LAN peer could steer the router's ingress endpoint to dial an address of its choice.** Closed by S8. |
| S8 | `Endpoint::connect` calls `connect_with_opts`, which runs the `before_connect` hook before address resolution and before any packet. A rejection returns `LocallyRejected`. The gossip dialer uses `Endpoint::connect`. | `iroh` `endpoint.rs`, `endpoint/hooks.rs`; `iroh-gossip` `net.rs` dialer | The ingress endpoint rejects every outbound connection. It never dials. |
| S9 | The `after_handshake` hook runs for incoming and outgoing connections with the `Connection`. `Connection::paths()` lists each path's remote address and whether it is selected; `paths_stream()` reports changes. | `endpoint/hooks.rs`, `endpoint/connection.rs`, `path_watcher.rs` | The source rule is checked at handshake and again for each record. |
| S10 | A high-priority `Join` or `Neighbor` is always admitted to the active view. When the view is full a random member is dropped. | `proto/hyparview.rs`, `on_join`, `add_active` | A LAN peer can churn the router's neighbor set. The connection cap and idle rule bound it. Availability only. |
| S11 | Frames above the instance's maximum message size are refused on read. The default is 4096 bytes, the floor 512. | `net/util.rs`, `proto.rs` | The service instance uses 2048. |
| S12 | The broadcast layer drops a message whose content hash it has seen in the last 90 seconds. | `proto/plumtree.rs`, `message_id_retention` | Evidence re-broadcasts carry a changing tag so they are not suppressed. |

### Endpoint on the router

meshd runs a second iroh endpoint and a second gossip instance for this purpose only.

- **Socket.** One UDP socket bound to the router's own client gateway address, `10.42.<x>.1:49738`. Never a wildcard, never an address on `br-mesh` or `mjolnir0`.
- **Protocols.** Its protocol router registers exactly one ALPN, `mjolnir/edge-gossip/1`, served by the service gossip instance built with `Builder::alpn`. The stock gossip ALPN `/iroh-gossip/1`, the tunnel ALPN and the capability ALPN are not registered on it. The backhaul endpoint does not register `mjolnir/edge-gossip/1`. A distinct ALPN means a backhaul peer and a service peer cannot complete a gossip handshake with each other even if a packet reaches the wrong socket.
- **One topic.** The service instance subscribes to exactly one topic, `blake3("mjolnir/edge-service/v1")`, with an empty bootstrap list. The backhaul instance never subscribes to it. The service instance never subscribes to the mesh topic.
- **Never dials.** The ingress endpoint installs a hook whose `before_connect` rejects every outbound connection (S7, S8). Publishers dial the router; the router replies on those connections.
- **Source rule.** The same hook's `after_handshake` rejects a connection unless every path's remote address is an IPv4 address inside this router's own client `/24` and is not the gateway address. The gateway address is routed mesh-wide, so this check is what keeps a client on another AP out. The gossip instance never sees a rejected connection.
- **Path changes.** The router watches each accepted connection's paths. A path outside the client `/24` closes the connection.
- **Limits.** At most `MAX_NEIGHBORS` connections and at most 2 per source address; a handshake beyond either is rejected. The membership active-view capacity is `MAX_NEIGHBORS`, so the gossip layer does not evict a neighbor below the connection cap. A connection whose peer is not the publisher of a record that passed steps 1 to 7 of [ingest](#ingest-and-bridge) within 10 seconds of connecting, or for 120 seconds afterwards, is closed. A publisher whose service is unhealthy sends nothing, is closed under this rule, and rejoins with backoff.
- **Identity.** It uses the router's existing node key. The publisher is configured with node ids the operator already holds in the fleet inventory. The node id is already public on `GET /api/node`.
- **Discovery.** Relays disabled. No mDNS, no pkarr, no address publication. Address lookups are cleared at build. The lookup that the gossip instance adds for itself (S7) is never consulted, because nothing dials.
- **Lifecycle.** The endpoint and its gossip instance exist while the gateway address is on `br-lan`. When the client subnet changes, the reconcile pass shuts both down and binds the new address. Publishers rejoin. A failed bind leaves no ingress, is retried on the next pass, and never affects the backhaul endpoint.
- **Firewall.** No rule is added. The `lan` zone already accepts input. The source rule and the no-dial rule are the controls, and both are tested.

The `identity-derived-ula` requirement on the backhaul endpoint holds word for word. The delta for that capability is an ADDED requirement that fences the ingress off from it.

### Messages on the service topic

A postcard enum, `EdgeTopicMessage`, separate from `GossipMessage` and pinned by fixture. A mesh `GossipMessage` is never decoded from this topic and an `EdgeTopicMessage` is never decoded from the mesh topic.

| Variant | Sender | Scope | Content |
|---|---|---|---|
| `Record` | publisher | swarm | `payload`, `sig` |
| `Challenge` | router | neighbors | `service_key`, one 16-byte nonce |
| `Verdict` | router | neighbors | `record_id` (first 16 bytes of `blake3(payload)`), a code, and for `stale` the router's current `(epoch, seq)` |
| `Conflict` | router | neighbors | a signed record under the same key from another host |

A router reads only `Record` from this topic. It ignores and counts the other three, whoever sent them. A publisher honors `Challenge`, `Verdict` and `Conflict` only when the scope is `Neighbors`, `delivered_from` is one of its configured ingress routers, and the key is its own. It verifies a `Conflict` record's signature itself. It ignores `Record`.

Verdict codes: `accepted`, `duplicate`, `stale`, `not_approved`, `bad_format`, `bad_signature`, `not_neighbor`, `wrong_address`, `contested`, `rate`.

### Ingest and bridge

For each `Record` received on the service topic the ingress router runs these in order. Any failure sends the verdict and bridges nothing.

1. Rate: at most 10 records in any 5 seconds per forwarder (`delivered_from`), else `rate`.
2. Sizes.
3. Version line, canonical parse, field validation (see [Signed record](#signed-record)).
4. `service_key` is in this router's allowlist.
5. Signature.
6. Publisher presence: the signed `host_node_id` is a current direct neighbor on the service topic, else `not_neighbor`.
7. Target address: the signed `ip` equals the remote address of that neighbor's selected path, read now, else `wrong_address`.
8. [Classification](#receiver): `accepted`, `duplicate`, `stale` or `contested`.

Only `accepted` is bridged: the router applies the record locally through the same function that handles a record from the backhaul, then broadcasts `EdgeServicePublish` on the mesh topic carrying the same `payload` and `sig` bytes. The forwarder is logged and plays no part in steps 4 to 8.

Checks 6 and 7 exist only at the ingress. They stop a misconfigured publisher from announcing another device's address. They are not what protects far routers; see [Independent verification](#independent-verification).

Nothing flows from the backhaul into the service topic except, as neighbor-scope messages written by the router itself: a relayed nonce, a verdict, and a conflict notice.

### Publisher endpoint

The publisher runs one iroh endpoint under the device's own key, and one gossip instance with ALPN `mjolnir/edge-gossip/1`.

- It registers no ALPN for incoming connections, so it accepts none. Compliant publishers therefore never neighbor each other, and each one's only neighbor is its router.
- A `before_connect` hook rejects every outbound connection except to a configured ingress router id.
- Relays disabled, no mDNS, no address publication. It supplies one static address for each configured router id: the current default gateway, port 49738.
- It subscribes to the service topic with the configured router ids as bootstrap. It is **joined** while one of them is a topic neighbor. When not joined it calls `join_peers` again with backoff from 1 to 30 seconds.
- It broadcasts `Record` with swarm scope. That is the first gossip broadcast of every announcement.

## Admission: approved service keys

Each router reads `/etc/mjolnir/edge-service-keys`.

- **Format.** One entry per line: 64 lowercase hex characters of an Ed25519 public key, then optionally whitespace and a comment. Blank lines and lines starting with `#` are ignored.
- **Fail closed.** A missing or unreadable file means no approved keys. A malformed line is skipped and logged; other lines still count. Only the first `MAX_KEYS` valid distinct keys in file order count; later ones are logged and ignored. At most the first 64 KiB is read; a line cut by that limit is ignored and logged.
- **Reload reads the content.** Every 30 seconds, and on `SIGHUP`, the router opens the path again, reads it, parses it, and compares the resulting key set with the set in force. It does not consult modification time, size or inode. A replacement of the same size with the same modification time is therefore seen on the next poll.
- **Adding a key.** The router starts tracking the key and issues a challenge for it.
- **Removing a key.** On the poll that no longer finds the key, the router drops the key's record, liveness and conflict state, hides the service at once, closes the ingress connection of that key's publisher, and answers further records `not_approved`. Clients may hold the old DNS answer for one TTL (30 seconds).
- **Unreadable transitions.** A poll that cannot read the file removes every key, as above. A later poll that can read it adds them back; each service is hidden until its publisher answers a new challenge.
- **Each router decides alone.** The allowlist is not gossiped. A router shows only keys in its own file. A router without the key still forwards the bytes at the gossip layer, like any message it cannot decode.

Provisioning the wiki key means placing its public key in that file on the ingress router and on every router that should show the wiki. A helper, `deploy/openwrt/edge-service-keys.sh add|remove|list`, edits the file on the routers of the selected installation by temp file and rename, then sends `SIGHUP` so the change applies at once. The 30-second guarantee does not depend on the signal. Running the helper against the fleet is an operator action that needs its own authorization.

The allowlist is the whole admission control for what a router shows and bridges. It does not control who may connect to the service topic; see [Residuals](#residuals).

## Signed record

### Backhaul gossip variants

Appended to `GossipMessage` after `IrohDialPublish`:

```rust
EdgeServicePublish { record: EdgeServiceRecord }          // discriminant 16, pinned by test
EdgeServiceChallenge {                                    // discriminant 17, pinned by test
    service_key: [u8; 32],
    nonce: [u8; 16],
    challenger: String,   // router node id, diagnostic only
}
EdgeServiceConflict {                                     // discriminant 18, pinned by test
    a: EdgeServiceRecord,
    b: EdgeServiceRecord,
    tag: u64,             // random, see S12
}

pub struct EdgeServiceRecord {
    pub payload: String,  // the exact signed text
    pub sig: String,      // 128 lowercase hex chars, Ed25519 over payload bytes
}
```

Receivers verify the signature over `payload.as_bytes()` as carried and parse second. Nothing re-serializes before verifying.

### Payload, version 1

Eleven lines joined by a single `\n`. No trailing newline, no `\r`, at most `MAX_PAYLOAD` bytes.

| # | Field | Form |
|---|---|---|
| 1 | domain | the literal `mjolnir-edge-service:v1` |
| 2 | `service_key` | 64 lowercase hex chars, the Ed25519 public key that signs this payload |
| 3 | `epoch` | decimal `u64`, at least 1 |
| 4 | `seq` | decimal `u64`, at least 1 |
| 5 | `host_node_id` | 64 lowercase hex chars, the iroh endpoint id of the publishing device |
| 6 | `ip` | dotted-decimal IPv4 |
| 7 | `port` | decimal, 1 to 65535 |
| 8 | `scheme` | `http` or `https` |
| 9 | `app_path` | empty for a plain service, otherwise a path of at most 128 bytes that passes `validate_app_marker(1, path)` |
| 10 | `answers` | empty, or 1 to 16 nonces of 32 lowercase hex chars each, joined by `,`, no repeats |
| 11 | `label` | friendly label |

Decimals have no sign, no leading zeros and no padding. The label is last so free text cannot shift a field. No field carries a time.

Label rules: valid UTF-8, 1 to 48 bytes, no leading or trailing space, no character below U+0020, no U+007F, none of U+200E, U+200F, U+202A to U+202E, U+2066 to U+2069.

`ip` must be a client-LAN host: `10.42.x.y` with `y` not 0, 1 or 255, the same rule as `acceptable_dial_ipv4`.

Canonical check: the receiver rebuilds the payload from the parsed fields and requires byte equality with what it received. That one check enforces every formatting rule.

Everything a router projects is inside the signature. The DNS name is derived from the key and never carried. The domain line separates this signature from `mjolnir-name-claim:v1`, `mjolnir-iroh-dial:v1` and `mjolnir-https-alias:v1`. A later payload format takes a new domain line; a v1 receiver rejects it as `bad_format`.

### Independent verification

Every router that receives `EdgeServicePublish` from the backhaul repeats steps 2 to 5 and step 8 of the ingest list against its own allowlist and its own state. It trusts no upstream router's verdict. Bridging by the ingress router, forwarding by an old router, or relaying by an observer conveys nothing.

What a far router does not check is that the publisher held the address or the host id; only the ingress can see those. Both fields are inside the signature of an approved key, so the party that can set them is the key holder the operator approved.

## Ordering, copies and conflict

### Order

For one key and one host, a record is newer than another when its `(epoch, seq, payload bytes)` is lexicographically greater. Payload bytes break an equal `(epoch, seq)` so that every router settles on the same record whatever the arrival order.

### Publisher

The service identity file holds the secret key and the epoch:

```json
{ "version": 1, "secret_key": "<64 hex>", "epoch": 1795910400 }
```

Mode 0600. At every start the publisher does this, in order, before it opens any network socket:

1. Open or create the lock file `<identity path>.lock` (mode 0600) and take an exclusive non-blocking `flock` on it. If the lock is held, exit `identity_locked`. The lock file is never renamed, replaced or removed by the publisher, and the lock is held until the process exits.
2. Read the identity file.
3. Compute `epoch = max(stored_epoch + 1, wall_clock_seconds, --min-epoch)`. If `stored_epoch` is `u64::MAX`, exit `counter_exhausted`.
4. Write the new content to a temp file in the same directory, `fsync` it, rename it over the identity file, then `fsync` the directory.
5. If any step from 2 to 4 fails, exit `identity_write_failed` and send nothing.

`seq` starts at 1, is kept in memory and increases by one for each record. If it would pass `u64::MAX` the publisher exits `counter_exhausted`; it never wraps.

The lock is a different file from the one that is replaced, so a process that starts after the rename meets the same lock. The lock covers one device. A copy of the identity file on another device is a different lock; that case is handled by the conflict rules below. The identity file must be on a local filesystem. Removing the lock file while a publisher runs defeats the lock and is an operator error.

### Receiver

Per approved key a router holds, in memory only: the epoch `E`, the host `H` first accepted in `E`, the newest record of `E` from `H`, a `contested` flag for `E`, and while contested, one record from each of two hosts as evidence.

Classification runs only on a record that passed format, allowlist and signature. It runs before any stale or duplicate filtering, in this order:

| Incoming authenticated record | Result |
|---|---|
| `epoch < E` | `stale`, no change |
| `epoch > E` | `accepted`. `E`, `H` and the record are replaced. `contested` and liveness are cleared. |
| `epoch = E`, host ≠ `H` | `contested`. The flag is set for `E`. The record is kept as evidence if none is held for a second host. |
| `epoch = E`, host = `H`, already contested | `contested`, no other change |
| `epoch = E`, host = `H`, greater order | `accepted`, replaces the record |
| `epoch = E`, host = `H`, identical bytes | `duplicate`, no change |
| `epoch = E`, host = `H`, lower order | `stale`, no change |

A router with no state for the key treats any record as `epoch > E`.

**Contention is latched.** A key contested in epoch `E` stays contested until a record of a greater epoch is accepted. There is no timeout. The flag is a function of the set of hosts the router has seen in the greatest epoch, not of the order in which it saw them: a router that saw hosts A and B in `E` is contested whether A or B came first and however their sequence numbers interleave. A contested key is hidden and is not challenged.

**Evidence reaches the other routers.** When a router sets the flag, and on an independent timer every `EVIDENCE_INTERVAL` while that approved key remains contested, it broadcasts `EdgeServiceConflict` with its two evidence records and a fresh random tag. A router that receives one verifies each record independently (format, allowlist, signature) and classifies each as above. Because classification precedes the stale filter, an evidence record with a low sequence number still sets the flag. A router that never heard the second host directly therefore learns of it from any router that did, provided a router retains the evidence and a retry eventually arrives. The tag only defeats duplicate suppression (S12); it carries no authority.

**Notices reach the publishers.** Whenever an ingress router classifies a record from its own neighbor as `contested`, or as `stale` against a held record of a greater epoch from another host, it sends that publisher a `Conflict` with the other host's signed record, along with the verdict. This repeats on every such record, so a lost notice is replaced on the publisher's next send.

A publisher exits with `owner_conflict` on a verified `Conflict` whose epoch is greater than or equal to its own and whose host differs. It ignores any other.

### Convergence

Take routers that share an allowlist and are connected.

- *One host per epoch.* Every router ends on the greatest `(epoch, seq, bytes)` it received. Lost records are replaced by the next renewal.
- *Two hosts in epoch `E`.* A router that receives a record from each sets the flag. It then broadcasts both records as evidence. Every router that receives the evidence sets the flag. Evidence retries continue even after both publishers exit. Cancel the timer on key removal or a greater accepted epoch. Restart drops volatile evidence; if every holder restarts before delivery, the latch cannot be reconstructed without new evidence. Evidence never refreshes a listing. Each ingress router tells its publisher on every record. Compliant publishers exit. Given retained evidence and eventual delivery, all participating approved receivers are contested and hidden, even after both publishers stop. A publisher that ignores notices changes nothing; the key stays hidden.
- *Reordering.* The flag does not depend on order. Trace: R1 hears A then B; R2 hears B then A; afterwards only A sends. Both are contested with `E` and stay so. Neither clears on a timer.
- *Evidence heard before either record.* The two records are classified one after the other. The first sets `E` and `H`; the second sets the flag.
- *Recovery.* The operator starts exactly one publisher. It takes a greater epoch. Every router accepts it, clears the flag and challenges it. If two copies are started again in the same second they contest the new epoch as well.
- *Partition.* Each side shows the publisher it can hear. On rejoin, different epochs resolve to the greater one and the other publisher is told to exit; one shared epoch latches contention on both sides.

Migration is: stop the old publisher, copy the identity file, start the new one. The new process takes a greater epoch and every router prefers it. A delayed record from the old host is `stale`. Exclusive ownership requires stopping the old publisher. The protocol detects the mistake and fails closed; it does not pick a winner between two live hosts in one epoch.

A regressed epoch (old backup and a clock behind) gets verdict `stale` with the router's current order. The publisher reports it and the operator restarts with `--min-epoch`.

## Liveness

### Rule

**An answered nonce is the only thing that makes or keeps a service fresh.** When a router accepts a record that lists a nonce the router itself issued for that key at local time `t`, and that nonce is still outstanding:

```
fresh_until = max(fresh_until, t + HIDE_AFTER)
```

The nonce is then deleted. Nothing else writes `fresh_until`. A record that lists no nonce of this router is a valid renewal of the target and refreshes nothing. Arrival time is never used. No publisher clock and no wall clock is read.

Per key the router holds, in memory only: up to `MAX_NONCES` outstanding nonces with their issue times, and `fresh_until`. A nonce expires `HIDE_AFTER` after issue, when it could no longer raise `fresh_until` above the present.

`accepted` is required. A `stale`, `duplicate` or `contested` record that lists a nonce refreshes nothing and leaves the nonce outstanding.

A record of a greater epoch clears `fresh_until` and the outstanding nonces, so the new epoch's target is shown only after its own answer. Setting the contested flag and removing the key from the allowlist clear them too.

### Clock

`t` and “now” are read from one suspend-aware monotonic clock on the router: `CLOCK_BOOTTIME` on Linux. `std::time::Instant` does not count suspended time on Linux and is not used for this. A router that sleeps past `fresh_until` wakes with the service hidden. Tests inject the clock. Arithmetic is on `u64` milliseconds of that clock with saturating addition; no signed or publisher-supplied time enters it.

### Why no drift bound is needed

The second design extrapolated the publisher's clock from one anchor, so its bound depended on the two clocks' relative rate. Here the router measures one interval of at most 90 seconds on its own clock, from an event it created to the present. The publisher's clock rate cannot enter. The review's trace (publisher clock 500 ppm fast, renewal withheld 5 seconds) now gives the same `fresh_until` for prompt and withheld delivery, because the withheld record either lists one of this router's nonces, in which case `fresh_until` is that nonce's issue time plus 90 seconds whenever it arrives, or it lists none and changes nothing.

### Challenge schedule

A key is **active** on a router for `ACTIVE_WINDOW` after the last authenticated record the router classified as `accepted` or `duplicate` for it. A router issues a 128-bit random nonce for a key:

- once at startup and once when the key is added, as soon as the backhaul has a neighbor or the service topic has one;
- at once when it accepts a record while the key is not fresh (first record, new epoch, recovery);
- every `CHALLENGE_INTERVAL` while the key is active;
- every `CHALLENGE_RETRY` while the key is active and the newest nonce is unanswered.

It never issues two nonces for one key less than `CHALLENGE_RETRY` apart, and never for a contested key. The oldest outstanding nonce is dropped when a fifth would be kept.

With a healthy publisher each router's nonce is answered within a few seconds, so `fresh_until` sits about 85 to 90 seconds ahead and is pushed forward every 30 seconds. Two whole rounds can be lost without the service hiding, and each lost message is retried after 5 seconds.

### Transport across APs

Every router follows the same rules. The ingress router has no special standing for liveness; it must have its own nonce answered like any other.

- The challenger broadcasts `EdgeServiceChallenge` on the mesh topic. If it has a service-topic neighbor it also sends `Challenge` there with neighbor scope.
- A router that receives `EdgeServiceChallenge` from the backhaul relays it as a neighbor-scope `Challenge` on its service topic only when the publisher of its held record for that key is one of its current neighbors. It relays at most 8 per second per key, queues at most 32 and drops the rest. Other routers ignore the message.
- The publisher keeps at most 64 pending nonces, each for at most 30 seconds, and drops new arrivals beyond that. It lists up to `MAX_ANSWERS` of the oldest pending nonces in its next record. A record goes out on every 30-second tick, and earlier when a nonce has waited `ANSWER_WINDOW` and the previous record is at least `MIN_RECORD_GAP` old. It answers only while its last health probe passed.
- The answering record is an ordinary record: service topic, ingest checks, bridge, backhaul. Every router classifies it. The router that issued a listed nonce refreshes on it.

Challenges are unsigned. A forged one makes the publisher sign one more ordinary record, inside the limits above.

**Load.** In steady state each router sends one challenge per active key per 30 seconds on the backhaul, and the publisher sends one record per 30-second tick plus early answers no closer than 2 seconds apart. With `R` routers a publisher sends at most `1 + ceil(R / 16)` records per 30 seconds when the nonces arrive together, and at most 15 when they are spread. This is sized for a fleet of tens of routers and at most 64 keys.

### What this guarantees

- **A recording shows nothing.** A router shows a service only after a record lists a nonce that router created. A recording cannot contain a nonce created after it was made. This covers a router that just started, one that missed the epoch, and several such routers fed the same recording.
- **Delay never extends liveness.** `fresh_until` depends only on the issue times of the router's own answered nonces. Delivering an answer late, replaying it, or withholding it and releasing it yields the same value as prompt delivery or, once the nonce has expired, nothing.
- **Unchallenged announcements never refresh.** A stream of valid renewals with no nonce of this router leaves `fresh_until` where it was.
- **Bound.** While a service is visible on a router, its key holder signed a record less than 90 seconds ago by that router's clock. After the publisher's last signature each router hides the service within 90 seconds, and no sooner than about 60 seconds when rounds were being answered normally. Clients add up to one DNS TTL, 30 seconds.
- **Router restart.** Everything is forgotten. The service is hidden until the router's own challenge is answered, normally a few seconds after gossip connects. The answering record is the publisher's newest, so replays of earlier records are then `stale`.
- **Router suspend.** The clock counts the suspended time. A router that slept past `fresh_until` shows nothing until a new answer.
- **Publisher restart.** New epoch, so each router hides the service until the new epoch answers that router's nonce: a gap of a few seconds per router.
- **Stop or crash.** Answers cease. Each router hides the service at its `fresh_until`.

### Residuals

Each of these can hide a service. None can show one, change a target, or put a message on the backhaul that the bridge did not verify.

- **The service topic is open to the client LAN.** iroh-gossip has no admission control, so any device on the AP's client `/24` can connect and join. It then receives the swarm-scope messages of other LAN members, which the gossip layer forwards before the router verifies anything (S6). Records are public by design. Such a device can also flood the topic up to the message size limit, fill connection slots, and churn the neighbor set (S10). The connection cap, the per-address cap, the idle rule and the per-forwarder rate limit bound the cost to the router.
- A mesh member that replays a genuine other-host record of the current epoch latches contention until the operator restarts the publisher. One that floods challenges can crowd out real ones.
- If routers have lost their state and the live publisher runs at a lower epoch than an old recording (restored backup, clock behind), replaying the recording makes routers hold the old epoch and reject the live one as `stale`. The service is hidden, not shown, because the recording cannot answer a nonce. The operator restarts with `--min-epoch`.
- A stolen identity file is a stolen service until the operator removes the key from the allowlists.

A hostile mesh member can already disrupt the mesh by other means; hardening that is outside this change.

## Bounded state

| State | Bound | When full |
|---|---|---|
| Tracked keys per router | allowlist, first 64 | later entries ignored and logged |
| Records per key | 1, plus 2 evidence records while contested | replaced by order |
| Outstanding nonces per key | 4 | oldest dropped |
| Ingress connections per router | 32, and 2 per source address | handshake rejected |
| Records per forwarder | 10 per 5 s | dropped with `rate` |
| Challenges relayed per key | 8 per s, queue 32 | dropped |
| Evidence broadcasts per key per router | 1 per 30 s | skipped |
| Pending nonces at the publisher | 64, 30 s each | new arrivals dropped |

Nothing in this lane is written to router flash except the operator's allowlist. Every drop is counted and logged with the key and a reason code. Every overflow is recovered by the next challenge retry or renewal. Routers with the same allowlist and the same traffic reach the same visible set; a router at a limit is an availability loss on that router, not a divergent answer.

## Name and namespace

### DNS shape

```
label16 = https_label(service_key_bytes)      // existing helper: base32-lower of blake3(key)[..10]
name    = "s-" + label16                      // 18 chars, e.g. s-k3v7q2mhx4bnc6ta
fqdn    = name + ".mesh"
```

- **Stable.** It depends only on the key. It survives a rename, an address change, a reboot and a move to another Pi.
- **One label.** The DNS tables and hello.mesh both key on the single string before `.mesh`. A two-label form such as `wiki.<owner>.mesh` would collide in shape with scoped device names.
- **No label in the name.** A form such as `wiki-<owner>.mesh` would change when the wiki is renamed and would put unreviewed free text into DNS.
- **Existing derivation.** `https_label` and its cross-language fixtures exist. The `s-` prefix keeps this apart from the HTTPS alias zone.
- **Readable enough.** Visitors arrive through hello.mesh, which shows the friendly label with the name beside it.

The shape is frozen once fixtures and field devices exist. Shared short aliases remain deferred.

### Reservation

The edge pattern is exactly `s-` followed by 16 characters from `[a-z2-7]`, matched after the responder's lower-casing.

- **New legacy claims are refused.** `POST /api/name-claim`, the name-claim spool sweep, `POST /v0/publish`, `mjolnir-meshd publish`, and the gossip apply arms for `ServicePublishV2` and `LeasedNamePublish` reject a name that matches the pattern, with reason `reserved`.
- **Existing legacy entries are suppressed, not grandfathered.** A matching entry already in a legacy book is left on disk and is never answered in DNS or listed in the directory.
- **No fall-through.** A pattern name is answered from the edge table only. Visible: `A`, `SRV 0 0 <port> <qname>` and `TXT` are answered, any other type is NODATA. Hidden, unapproved or unknown: NXDOMAIN with SOA for every type. TTL stays 30 seconds.
- **Other namespaces.** `hello`, `id`, flat names that do not match, scoped two-label names, mDNS-style names and HTTPS aliases behave as before. The label is never a DNS name.
- **Operator consequence.** After upgrade no one can claim an 18-character name of that exact shape through a legacy path. No such name is expected in the fleet; the rollout checks before upgrading.
- **Label contention.** If two approved keys with held records derive the same `label16`, both are hidden and logged. The rule exists so the answer is deterministic.

One key may hold a leased name through the HTTP path and publish an edge service. The lanes are independent.

## Projection

A service is **visible** on a router while all of these hold: its key is approved, a record is held, the key is not contested, its DNS label is not contested, and `now < fresh_until`. DNS and the directory read this one predicate.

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

hello.mesh changes in one place. For a row whose name matches the edge pattern, the Services title and the Apps tile fallback use `txt.label`; the name `s-….mesh` is shown beside it as text. A `label` key on any other row is ignored. A manifest name still wins for an app tile.

The Pi application must accept the header `Host: s-<label16>.mesh`. `https` is allowed in the record, but no certificate for `s-….mesh` exists, so the field test uses `http`.

## Publisher

`mjolnir-node publish --config <file>`. `listen` stays as it is and originates nothing. The publisher joins the service topic only. It never joins the mesh topic.

Configuration: identity file path, label, scheme, port, optional app path, `address` (an IPv4 literal or `auto`), and `ingress`, a list of router node ids. `auto` takes the source address the kernel would use toward the default gateway, re-read each tick.

Each tick (30 seconds, and once at start):

1. Health: one TCP connect to `address:port`, 5-second timeout. On failure the tick sends nothing and nonces go unanswered.
2. When not joined the tick sends nothing and reports `disconnected`.
3. Otherwise build, sign and broadcast the next record.

Progress events (text, or the observer's NDJSON envelope under `--json`), each claiming only what was observed:

| Event | Means |
|---|---|
| `identity` | service key, derived name, host node id, epoch |
| `joined` | which configured router is a topic neighbor, or `disconnected` |
| `health` | local service probe result |
| `sent` | a record was handed to gossip. Not delivery, not acceptance. |
| `verdict` | the ingress router's code for that record, matched by `record_id` |
| `challenged` | nonces received from the ingress router and answered |
| `projected` | this device resolved its own `s-….mesh` at its gateway and got its own address |
| `not_projected` | three records were accepted and the name still does not resolve |
| `owner_conflict` | a verified conflicting record; the publisher exits |

`verdict accepted` proves the local router verified and bridged. `projected` proves the local router also had its own nonce answered and shows the service. Neither proves the far AP; the field test does. The exit statuses `identity_locked`, `identity_write_failed`, `counter_exhausted` and `owner_conflict` are distinct.

Key provisioning on the Pi: `mjolnir-node service-key new --out <file>` creates the identity file at mode 0600 and prints the public key and name. `mjolnir-node service-key show --in <file>` prints them again. The publisher never creates a key implicitly.

The observer needs no new mode. It decodes the three backhaul variants where it can already join the mesh topic. This change gives it no client-LAN path and it does not join the service topic.

Routers log each edge decision as a structured event with the key, the event (`accepted`, `rejected`, `bridged`, `challenged`, `refreshed`, `hidden`, `contested`), the forwarder where known, and a reason code, so the far AP's state is diagnosable from its own log.

## Routability

**Pi to ingress.** The Pi sends UDP to its own default gateway on port 49738. Nothing is routed.

**Visitor to the Pi.** The Pi holds a `10.42.x.y` address inside the AP3000's routed `/24`, which babel carries mesh-wide. The m3000 client resolves `s-….mesh` at its own gateway and connects directly. To verify on the bench: forwarding between client `/24`s is allowed for the service port, the AP does not isolate the Pi from routed traffic, and the Pi's firewall accepts the port.

## Mixed fleet and rollout

| Party | Sees variant 16, 17 or 18 | Effect |
|---|---|---|
| Old meshd | decode error, logged and skipped | No DNS answer, no row, no ingress, no reservation. Still forwards at the gossip layer. |
| New meshd, key not approved | verifies up to the allowlist, then drops | Name is NXDOMAIN. Pattern is reserved. |
| New meshd, key approved | full behavior | |
| Old observer | `decode_error` event | Harmless. Build the observer from the same commit. |
| Old hello.mesh with new meshd | row titled `s-…` | Correct link; label only in the TXT list. |

Order, each fleet step subject to separate operator authorization:

1. Land the codecs, receiver, ingress, bridge, projection, reservation and hello.mesh title change. With an empty allowlist nothing is bridged or shown; the reservation and the open service topic on the client gateway are the only effects.
2. Before upgrading, list existing names that match the edge pattern on each router. Expect none; stop and report if any exist.
3. Upgrade routers with the existing health-gated rollout.
4. Provision the wiki public key on the AP3000, the m3000 and any other router that should show it.
5. Confirm both routers run the new build and list the key. Only then start the publisher.

Rollback:

- Stopping the publisher hides the service within 90 seconds. It does not lift the reservation.
- Removing the key hides the service on that router at the next poll.
- A downgraded router loses the ingress, the lane and the reservation. It again accepts and answers legacy names of the pattern shape. A fleet left mixed can answer such a name differently per router until it is uniform again.

No existing struct, book file, mesh topic id or backhaul ALPN changes.

## Assumptions to confirm in implementation

Findings S1 to S12 were read in the pinned sources. These were not, or cannot be settled by reading:

1. Two iroh endpoints in one process can share a secret key while bound to different sockets. If not, the ingress takes a key derived from the node secret, the publisher config lists that id, and the proposal's provisioning text changes with it.
2. With relays disabled, a relay URL supplied in a peer's gossip data causes no traffic. The no-dial hook should make this moot on the router; the publisher's hook makes it moot there.
3. An endpoint that registers no ALPN refuses incoming handshakes.
4. `Connection::paths()` is populated when `after_handshake` runs, and a client address change appears on `paths_stream()` before records from the new path are delivered. If the second half does not hold, step 7 of ingest still reads the path at each record.
5. Membership settings that differ between the router's service instance and the publishers do not break joining. iroh-gossip recommends identical settings.
6. iroh-gossip forwards mesh-topic bytes whether or not the forwarding node's application can decode them, in both directions.
7. No other in-flight change takes discriminants 16 to 18 first. Whichever lands second moves and re-pins.
8. `CLOCK_BOOTTIME` is available on the fleet kernels.
9. The Pi uses its gateway router for DNS, so `projected` means what it says.
10. Client-to-client forwarding across `/24`s works for the chosen port.

## Tests

Codec and receiver (`mjolnir-mesh`, default features, clock injected):

1. Golden fixture: one committed key, payload and signature, verified byte for byte and shared as JSON.
2. Discriminants pinned at 16, 17 and 18; postcard round trip; `EdgeTopicMessage` fixture.
3. Old-enum decoder errors on all three new variants and the receive loop survives.
4. Each single-field mutation fails verification, including `answers`.
5. Non-canonical forms rejected: trailing newline, `\r\n`, leading zero, uppercase hex, 10 or 12 lines, 1025 bytes, bad label characters, 49-byte label, 129-byte path, 17 answers, repeated nonce, epoch 0.
6. Name derivation matches `https_label` fixtures with the `s-` prefix; the pattern matcher accepts only the exact shape, in any input case.
7. Allowlist: unapproved key rejected before signature work; missing file; malformed line skipped; entry 65 ignored; add on poll; remove hides and closes the publisher's connection; **same-size replacement with preserved modification time removes the key within one poll**; readable → unreadable hides everything; unreadable → readable restores keys, each hidden until answered; file over 64 KiB.
8. Classification table: every row. Every permutation of three records for the one-host rows ends in the same state.
9. Equal `(epoch, seq)` from one host with different bytes: the greater bytes are held in both arrival orders, and a later greater `seq` wins in every interleaving.
10. Two hosts in one epoch: contested in both orders and interleaved, including when the second host's record has a lower `seq` than the held one. The review's trace: R1 gets A, B; R2 gets B, A; then 10 minutes of A only; both stay contested.
11. Contention has no timer: still contested after 24 hours of injected time. A greater epoch clears it.
12. Evidence: a router that heard only host A becomes contested on `EdgeServiceConflict`; evidence with one bad signature, two records of one host, different keys or different epochs is handled by classifying each valid record alone; evidence arriving before either record; evidence is re-sent no more than once per 30 seconds; two evidence broadcasts differ in bytes.
13. Both publishers on one LAN stop after their first notices. Drop the initial evidence to a third router, then reconnect it. With no more publisher traffic, deliver the next timed evidence and assert contested state. Repeat with one evidence holder restarted, then all holders restarted; check the volatile-state limitation.
14. No answered nonce, no visibility: a full recorded run at original spacing fed to a fresh receiver, to a receiver that missed the epoch, and to three fresh receivers at once.
15. Refresh: an answered nonce issued at `t` gives `fresh_until = t + 90 s`; an unknown nonce, an expired nonce, another router's nonce and a reused nonce give nothing; a `stale`, `duplicate` or `contested` record listing a live nonce gives nothing and leaves the nonce outstanding.
16. Unchallenged renewals: one answer, then valid renewals every 30 seconds for 10 minutes with no nonce of this router; hidden at exactly `t + 90 s`.
17. Delay invariance: while the nonce remains outstanding in the same epoch and the answer is accepted, its deadline is issue time + 90 s regardless of delay. At 91 s it gives nothing. Evict the nonce with a fifth retry, and separately deliver the higher-sequence answer batch first: rejected answers confer no freshness. Show recovery with a later retained nonce and accepted answer.
18. Soak, as R2 asks: 6 hours of injected time, publisher clock at +500 ppm and at −500 ppm, each record delayed by a random 0 to 9 seconds, challenges and answers each lost with probability 0.2. Invariant at every step: `fresh_until − now ≤ 90 s`, and `fresh_until` equals the issue time of the newest answered nonce plus 90 seconds. After the publisher stops, hidden within 90 seconds on the router clock. The result does not depend on the publisher clock rate.
19. Schedule: nonce at start, on first record, every 30 seconds while active, every 5 seconds while unanswered, never two within 5 seconds, none once the key is inactive, none while contested; fifth nonce drops the oldest.
20. Suspend: the injected clock jumps 120 seconds; the service is hidden on wake. A unit test pins that the production clock reads `CLOCK_BOOTTIME`.
21. Epoch change clears `fresh_until` and nonces; an old-epoch record afterwards is stale; a nonce issued before the change does not refresh the new epoch.
22. Receiver restart: nothing visible, challenge issued, visible after the answer, earlier records then stale.
23. Two keys labelled “Wiki”: both visible with distinct names in either order. Forced `label16` collision with an injected labeler: both hidden.

Service topic isolation (meshd and publisher, real loopback endpoints with a routed test subnet). **Positive:**

24. A publisher joins through the gateway address, broadcasts a record, the router receives it with `delivered_from` equal to the publisher, and exactly one `EdgeServicePublish` with identical bytes appears on the mesh topic.
25. A far router's `EdgeServiceChallenge` reaches the publisher as a neighbor-scope `Challenge` from the ingress router; the answering record is bridged; the far router refreshes and the ingress router does not refresh on the far router's nonce.
26. Forwarder distinct from publisher: publishers A and B are both neighbors of the router; a test peer B delivers A's valid record first. It is accepted on A's standing, logged with forwarder B, and bridged once.
27. Two publishers with two approved keys behind one router are both bridged and both shown.
28. Three-router chain whose middle node cannot decode variants 16 to 18: records and evidence reach the far node, and the far node's challenge reaches the publisher.

**Negative.** Each asserts that a tap subscribed to the mesh topic on the backhaul sees nothing, unless stated:

29. A LAN client dials the ingress with `/iroh-gossip/1`, the tunnel ALPN and the capability ALPN: each handshake fails. A backhaul peer dials the backhaul endpoint with `mjolnir/edge-gossip/1`: the handshake fails.
30. A LAN client joins the service topic and broadcasts well-formed postcard `GossipMessage` values (`LeasedNamePublish`, a subnet claim, `EdgeServicePublish`): the router decodes none of them as mesh messages, applies nothing, bridges nothing.
31. A LAN client sends gossip frames for the mesh topic id to the ingress, and subscribes to the mesh topic id with the router as bootstrap: the router creates no topic state, the client gets no neighbor and no mesh message.
32. A correctly signed record under an unapproved key: `not_approved`, not bridged. Another LAN member of the service topic may receive it; the test asserts that and documents it.
33. An approved key with a bad signature, and with a non-canonical payload: not bridged.
34. A forged `ForwardJoin` and a forged `Shuffle` naming a peer at an address outside the client `/24`, and one inside it: a capture socket at each address receives no packet from the router, and the router's connect counter shows only local rejections.
35. A peer whose address is outside the client `/24`, and one using the gateway address, completes the QUIC handshake: the connection is rejected, no `NeighborUp` is emitted and no gossip frame is processed.
36. A valid record for host A delivered by B while A is not a neighbor: `not_neighbor`, not bridged.
37. A valid record whose signed `ip` differs from the publisher's path address: `wrong_address`. The publisher's address then changes mid-connection: the next record is judged on the new path; a path outside the `/24` closes the connection.
38. A LAN client broadcasts `Challenge`, `Verdict` and `Conflict` with swarm scope, and a peer that is not a configured ingress sends them with neighbor scope: the publisher ignores all of them and does not exit. The router ignores all three from any sender.
39. A mesh-topic `EdgeServicePublish` from another router is never re-sent on the service topic.
40. Limits: connection 33 and a third from one address are rejected; a silent neighbor is closed at 10 seconds; record 11 in 5 seconds from one forwarder gets `rate` while another forwarder is unaffected; an oversize gossip frame is refused.
41. The backhaul bind set and connection keys are unchanged while the ingress starts, stops, rebinds and fails to bind.

Projection and namespace (meshd, hello):

42. DNS `A`, `SRV`, `TXT` for a visible service; NODATA for `AAAA`; NXDOMAIN for every type when hidden; mixed-case query.
43. A legacy name matching the pattern is refused at each ingress with `reserved`; a restored legacy entry of that shape is never answered or listed.
44. Directory rows carry the table's fields; DNS and the directory agree at the `fresh_until` boundary; a mini-app row passes `is_mini_app`.
45. `hello`, `id`, flat, scoped and mDNS-style names behave as before with edge services present.
46. hello.mesh titles an edge row by `txt.label` with the name beside it, and ignores `label` on a non-edge row.

Publisher and observer (`mjolnir-node`):

47. `listen` originates nothing and joins no service topic. `publish` never subscribes to the mesh topic and never connects to an id outside its configuration, including after a forged `ForwardJoin`.
48. Order of events: `sent` precedes `verdict`; `verdict accepted` precedes `projected`.
49. Not joined: `disconnected`, no `sent`. Health failure: no record and no answer.
50. Restart: the epoch increases, and the identity file and its directory are synced before any socket opens. A fault injected at each of write, sync, rename and directory sync exits `identity_write_failed` with nothing sent.
51. Lock: a second process started before the first's rename, **and one started after the rename has completed**, both exit `identity_locked` without reading or changing the identity file. The lock file's inode is unchanged across ten restarts.
52. Exhaustion: stored epoch `u64::MAX`, and `seq` at `u64::MAX`, exit `counter_exhausted`; nothing wraps.
53. Two publishers with one key, different and equal epochs: `owner_conflict` on the right ones; an unverifiable `Conflict` is ignored.
54. Answering: 17 nonces in one window produce two records at least 2 seconds apart; the 65th pending nonce is dropped; a nonce held 31 seconds is dropped.
55. Observer JSON for a record includes name, fields and signature validity.

Field acceptance on authorized hardware: the wiki key is listed on both routers; the publisher on the Pi behind the AP3000 reports `joined`, `verdict accepted` and `projected`; a client on the m3000 resolves `s-….mesh`, sees the row with the right target and fetches the Pi application's page, for a plain service and a marked mini-app; the m3000 log shows its own nonce answered; a packet capture on the AP3000's `br-lan` shows no mesh-topic traffic on port 49738 and no packet from that port to an address outside the client `/24`; restarting meshd on the m3000 hides the service until a new answer; stopping the publisher hides it within 90 seconds plus DNS TTL; after a Pi reboot the same name returns with a greater epoch; removing the key on the m3000 hides it there only.

## Open questions for the reviewer and the operator

These are raised, not settled. Each has a default in this design.

1. **Is an open service topic on the client LAN acceptable for the first release?** Gossip-first means LAN devices can join the topic and see and forward each other's unverified messages (S6, [Residuals](#residuals)). The alternative that removes this is the AP-first session the steer superseded. A middle path, a key-signed join token checked in `after_handshake`, is a larger change.
2. **Is latching right for a copied key in one epoch?** Default: hidden until the operator starts exactly one publisher. It gives convergence without a timer and costs an operator action. A deterministic winner would keep the service up but can settle on the host the operator meant to retire.
3. **Who may approve a service key, and how does approval reach routers?** Default: the operator, by a per-router file. A gossiped, owner-signed allowlist is a separate change.
4. **Challenge traffic grows with routers × active keys.** Acceptable at the sizes above. A larger fleet would want the ingress to aggregate nonces.
5. **Hide time is 60 to 90 seconds after the last signature, not exactly 90.** This follows from measuring from the nonce, which is what makes the bound independent of clocks. The steer's “hidden at 90 seconds” is read as an upper bound.

## Follow-ups outside this change

- `docs/network-coordination/mesh-naming.md` gains a row for owner-qualified edge names at fold.
- Shared short aliases, revocation beyond allowlist removal, a gossiped allowlist, and admission control for the service topic.

### Retiring the old publisher

Before moving the identity file, stop and disable the old publisher service. Confirm that rebooting the retired Pi cannot start another writer with the old service key. An allowlist entry follows the key across hosts; it cannot distinguish two holders of that key. If exclusive custody is uncertain, remove approval pending operator recovery.
