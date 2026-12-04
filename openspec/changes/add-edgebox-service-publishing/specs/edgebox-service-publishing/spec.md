## ADDED Requirements

### Requirement: Explicit, direct publication

`mjolnir-node publish` SHALL originate signed records for its one configured service under a durable service key and SHALL make the first gossip broadcast of each record itself, with swarm scope, on the service topic. Publication SHALL NOT submit an HTTP name claim or any other HTTP request to publish. The publisher SHALL join the service topic only and SHALL NOT join the mesh gossip topic. Its endpoint SHALL accept no incoming connection and SHALL open a connection only to a configured ingress router. A node running only `listen` SHALL originate no service record and SHALL NOT join the service topic. The publisher SHALL never create a service key implicitly. It SHALL report a record as sent, as accepted by the ingress router, and as projected by the local router as three separate events, and SHALL NOT report remote success from a local send.

#### Scenario: Start behind one router

- GIVEN a healthy Pi-hosted service, an approved service key, and a configured ingress router that is the Pi's gateway
- WHEN the operator starts publishing
- THEN the Pi becomes a neighbor of that router on the service topic and broadcasts its record there
- AND the router returns `accepted`, broadcasts the same signed bytes on the mesh topic, and the publisher reports `joined`, `sent`, then `verdict accepted`
- AND the publisher reports `projected` only after its own owner-qualified name resolves to its own address at its gateway

#### Scenario: No ingress reachable

- GIVEN no configured ingress router is a neighbor on the service topic
- WHEN a renewal tick fires
- THEN nothing is sent, the publisher reports `disconnected`, and it rejoins with backoff

#### Scenario: Unhealthy service stops advertising

- GIVEN the local TCP probe of the configured address and port fails
- WHEN a renewal tick fires or a challenge arrives
- THEN no record is sent and the challenge is not answered

#### Scenario: The publisher stays off the mesh topic

- GIVEN a running publisher
- WHEN a peer on the service topic sends it membership messages that name other peers, or names the mesh topic
- THEN the publisher opens no connection to an id outside its configuration and holds no state for the mesh topic

#### Scenario: The observer stays passive

- GIVEN a node running `mjolnir-node listen`
- WHEN it runs for any length of time
- THEN it originates no service record and no challenge and does not join the service topic

### Requirement: Isolated service topic on the client LAN

A router SHALL serve service publication on a dedicated Iroh endpoint bound to its own client gateway address, UDP port 49738, with a dedicated gossip instance that shares no state with the backhaul gossip instance. That endpoint SHALL serve exactly one ALPN, `mjolnir/edge-gossip/1`. It SHALL NOT serve `/iroh-gossip/1`, the tunnel protocol, the capability protocol, or any other mesh protocol, and the backhaul endpoint SHALL NOT serve `mjolnir/edge-gossip/1`. The service gossip instance SHALL subscribe to exactly one topic, the service topic `blake3("mjolnir/edge-service/v1")`, and the backhaul instance SHALL NOT subscribe to it. The ingress endpoint SHALL NOT initiate any connection. It SHALL reject, at the end of the handshake and before the gossip instance sees the connection, any connection with a path whose remote address is outside its own client `/24` or is the gateway address, and SHALL close a connection that later gains such a path. It SHALL hold at most 32 connections and at most 2 per source address, and SHALL close a connection whose peer is not the publisher of an authenticated record within 10 seconds of connecting or for 120 seconds afterwards.

A router SHALL decode only `EdgeTopicMessage` from the service topic and SHALL act only on its `Record` variant. It SHALL NOT decode or apply a mesh `GossipMessage` received there. The ingress SHALL export only an accepted publication as `EdgeServicePublish` or a router-constructed `EdgeServiceConflict` containing independently verified evidence of contention for an approved key. Conflict evidence SHALL NOT refresh liveness. The only data that crosses from the backhaul to the service topic SHALL be messages the router itself writes with neighbor scope: a challenge nonce, a verdict, and a conflict notice.

#### Scenario: A record crosses the boundary once, verified

- GIVEN a publisher with an approved key that is a neighbor of the router on the service topic
- WHEN it broadcasts a valid record
- THEN the router receives it, verifies it, and broadcasts one `EdgeServicePublish` with identical bytes on the mesh topic

#### Scenario: General mesh protocols are refused on the ingress

- GIVEN a client on the router's LAN
- WHEN it dials the ingress address with `/iroh-gossip/1`, the tunnel ALPN, or the capability ALPN
- THEN each handshake fails and no gossip, tunnel or capability handler runs

#### Scenario: The service protocol is refused on the backhaul

- GIVEN a mesh peer on `br-mesh`
- WHEN it dials the backhaul endpoint with `mjolnir/edge-gossip/1`
- THEN the handshake fails

#### Scenario: Mesh messages sent on the service topic go nowhere

- GIVEN a LAN client that has joined the service topic
- WHEN it broadcasts well-formed mesh `GossipMessage` bytes there, including `LeasedNamePublish` and `EdgeServicePublish`
- THEN the router applies none of them and nothing appears on the mesh topic

#### Scenario: The mesh topic is not reachable through the ingress

- GIVEN a LAN client connected to the ingress
- WHEN it sends gossip frames for the mesh topic id, or subscribes to the mesh topic with the router as bootstrap
- THEN the router creates no state for that topic, the client gains no neighbor on it and receives no mesh message

#### Scenario: A LAN peer cannot make the router dial

- GIVEN a LAN client that is a neighbor on the service topic
- WHEN it sends membership messages naming a peer at any address, inside or outside the client `/24`
- THEN the router sends no packet to that address from the ingress endpoint

#### Scenario: A client on another AP cannot use this ingress

- GIVEN a device whose address is in another router's client `/24`
- WHEN it completes a handshake with this router's ingress
- THEN the connection is rejected, the device never becomes a topic neighbor, and no frame from it is processed

#### Scenario: A neighbor that publishes nothing is dropped

- GIVEN a LAN client that connects and sends no authenticated record
- WHEN 10 seconds pass
- THEN the router closes its connection

#### Scenario: The connection limit

- GIVEN 32 open connections
- WHEN another client completes a handshake, or one address opens a third connection
- THEN it is rejected and the existing connections are unaffected

### Requirement: Publisher, forwarder and target stay distinct

A router SHALL treat the publisher, the forwarder and the target of a record as three separate things. The publisher is the device named by the signed host node id. The forwarder is the peer that delivered the message. The target is the signed address and port. A forwarder SHALL have no authority: a record SHALL be judged identically whichever neighbor delivered it, and the forwarder SHALL be used only for rate limiting and logging. At the ingress, the publisher SHALL be a current direct neighbor on the service topic, and the signed address SHALL equal the remote address of that neighbor's selected path at the time the record is judged. A router SHALL NOT present itself, or any forwarder, as the owner or host of a record it carries. Router replies on the service topic SHALL be sent with neighbor scope, and a publisher SHALL honor a challenge, verdict or conflict notice only when it arrives with neighbor scope from a configured ingress router and names the publisher's own key.

#### Scenario: Another neighbor delivers the record first

- GIVEN publishers A and B are both neighbors of the router and A's key is approved
- WHEN A's valid record reaches the router from B
- THEN it is accepted on A's standing, logged with B as forwarder, and bridged once

#### Scenario: The publisher is not present

- GIVEN a valid record that names host A
- WHEN it reaches the router from B while A is not a neighbor of the router
- THEN the router returns `not_neighbor` and bridges nothing

#### Scenario: A publisher announces another device's address

- GIVEN a publisher at `10.42.7.23` with an approved key
- WHEN it broadcasts a correctly signed record whose address is `10.42.7.40`
- THEN the ingress router returns `wrong_address` and bridges nothing

#### Scenario: The publisher's address changes

- GIVEN an accepted publisher whose connection moves to a new address in the client `/24`
- WHEN its next record arrives
- THEN the record is judged against the new address

#### Scenario: Forged replies are ignored

- GIVEN a LAN client on the service topic
- WHEN it broadcasts a challenge, a verdict or a conflict notice with swarm scope, or a peer that is not a configured ingress router sends one with neighbor scope
- THEN the publisher ignores it and keeps running, and the router ignores it

### Requirement: Approved service keys

A router SHALL admit a record only when its service key is listed in that router's `/etc/mjolnir/edge-service-keys`. Each entry is one line of 64 lowercase hex characters, optionally followed by whitespace and a comment. A missing or unreadable file SHALL mean no key is approved. A malformed line SHALL be skipped and logged without affecting other lines. Only the first 64 valid distinct keys in file order, within the first 64 KiB, SHALL count. Every 30 seconds and on `SIGHUP` the router SHALL open the path again, read its content and compare the parsed key set with the set in force; it SHALL NOT decide that the file is unchanged from its modification time, size or inode. Removing a key SHALL, on that poll, drop the key's record, liveness and conflict state, hide the service, close the connection of that key's publisher, and reject its later records as `not_approved`. The allowlist SHALL NOT be learned from gossip, from a publisher, or from another router. A router SHALL apply its own allowlist to records from the backhaul exactly as to records from the service topic.

#### Scenario: The wiki key is provisioned first

- GIVEN the wiki public key is in the allowlist on the AP3000 and the m3000
- WHEN the wiki publishes behind the AP3000 and has answered a nonce from each router
- THEN both routers show it

#### Scenario: An unapproved key is never visible

- GIVEN a correctly signed record under a key in no allowlist
- WHEN it arrives on a service topic or from the backhaul
- THEN the ingress returns `not_approved` and bridges nothing, and no router answers its name or lists it

#### Scenario: A router without the key does not show it

- GIVEN the key is approved on the AP3000 only
- WHEN the wiki publishes
- THEN the AP3000 shows it and the m3000 answers NXDOMAIN and lists nothing

#### Scenario: Removing a key hides the service

- GIVEN a visible wiki
- WHEN the operator removes its key from one router's file
- THEN within 30 seconds that router hides the service, closes the publisher's connection if it holds one, and issues no further challenge for it
- AND other routers are unchanged

#### Scenario: A same-size replacement is seen

- GIVEN a visible wiki and an allowlist file
- WHEN the file is replaced by rename with one of the same size and the same modification time that lists a different key instead
- THEN within 30 seconds the router hides the wiki

#### Scenario: The file becomes unreadable and readable again

- GIVEN two visible services
- WHEN a poll cannot read the allowlist
- THEN both are hidden
- WHEN a later poll reads it again
- THEN both keys are tracked again and each service is shown only after it answers a new challenge

#### Scenario: A missing file approves nothing

- GIVEN the allowlist file is absent, or holds 70 valid keys
- WHEN records arrive
- THEN with no file every record is rejected, and with 70 keys the last six are rejected and logged

### Requirement: Signed record, verified at every router

A record SHALL be the eleven-line `mjolnir-edge-service:v1` payload and an Ed25519 signature by the service key over the payload bytes as carried. The payload SHALL be canonical: a receiver rebuilds it from the parsed fields and requires byte equality. It SHALL be at most 1024 bytes. It SHALL carry no time. Its target address SHALL be a client-LAN host, `10.42.x.y` with `y` not 0, 1 or 255. The signature SHALL cover every field a router projects: service key, epoch, sequence, host node id, address, port, scheme, app path and label, and the answered nonces. The DNS name SHALL be derived from the service key and SHALL NOT be carried.

Before bridging, the ingress router SHALL check, in order: the forwarder's rate limit, sizes, canonical form and field rules, allowlist, signature, publisher presence, target address, and then classification under `Ordering, copied keys and conflict`. It SHALL bridge only a record classified `accepted`, as `EdgeServicePublish` with the payload and signature bytes unchanged. For every other outcome it SHALL return the verdict without bridging the record as a publication. A contested outcome may produce a separate conflict-evidence pair. A router SHALL NOT sign or alter a record. It SHALL NOT re-broadcast a record except as conflict evidence under `Ordering, copied keys and conflict`.

Every router that receives `EdgeServicePublish` from the backhaul SHALL repeat the size, canonical, allowlist and signature checks and the classification against its own state before using the record. Bridging, forwarding or relaying a record SHALL convey no authority.

#### Scenario: A changed field fails everywhere

- GIVEN a valid record
- WHEN any one of its fields, including the answered nonces, is altered in transit
- THEN the ingress router and every backhaul receiver reject it

#### Scenario: A non-canonical payload is refused

- GIVEN a payload with a trailing newline, a leading zero, uppercase hex, 12 lines, or 1025 bytes
- WHEN any router receives it
- THEN it is rejected as `bad_format`

#### Scenario: A bad signature is not bridged

- GIVEN a record under an approved key whose signature does not verify
- WHEN it is broadcast on the service topic
- THEN the router returns `bad_signature` and nothing appears on the mesh topic

#### Scenario: The far router verifies again

- GIVEN the m3000 has the key approved and the AP3000 bridged a record
- WHEN the m3000 receives it from the backhaul
- THEN the m3000 checks form, allowlist and signature and classifies it itself before holding it

### Requirement: Ordering, copied keys and conflict

For one service key and one host, a record SHALL be newer than another when its `(epoch, sequence, payload bytes)` is lexicographically greater. Per approved key a router SHALL hold, in memory only: the greatest epoch seen, the host first accepted in that epoch, the newest record of that epoch from that host, a contested flag for that epoch, and while contested one record from each of two hosts.

A router SHALL classify a record only after it passes the format, allowlist and signature checks, and SHALL classify it before any stale or duplicate filtering, as follows. A lower epoch SHALL be `stale` and change nothing. A greater epoch SHALL be `accepted`, SHALL replace the epoch, host and record, and SHALL clear the contested flag and the key's liveness. In the held epoch, a record from a different host SHALL set the contested flag, at any sequence number. In the held epoch and from the held host, a greater order SHALL be `accepted` and replace the record, identical bytes SHALL be `duplicate`, and a lower order SHALL be `stale`; while the flag is set each of these SHALL be `contested` instead and SHALL change nothing.

A contested key SHALL be hidden and SHALL stay contested until a record of a greater epoch is accepted. Contention SHALL NOT expire on a timer. On entering contention and every 30 seconds while the approved key remains contested, including when both publishers have stopped, the router SHALL broadcast `EdgeServiceConflict` on the mesh topic carrying its two evidence records and a fresh random tag. A router that receives `EdgeServiceConflict` SHALL verify and classify each carried record independently, as if each had arrived alone. The tag SHALL carry no authority. A greater accepted epoch or removal from the allowlist SHALL cancel retries for the previous epoch. A rejoined router converges given eventual evidence delivery from a holder. Restart loses local evidence; if all holders restart before delivery, contested-state recovery requires new evidence and the service remains hidden without fresh proof.

An ingress router that classifies a record from its own neighbor as `contested`, or as `stale` against a held record of a greater epoch from another host, SHALL send that neighbor a conflict notice carrying the other host's signed record, every time. A publisher SHALL verify the notice's signature under its own key and, when the notice's epoch is greater than or equal to its own and its host differs, SHALL stop publishing, report `owner_conflict`, and exit with a distinct status.

#### Scenario: Move the wiki to a replacement Pi

- GIVEN a wiki with a service identity file and an owner-qualified name
- WHEN the operator stops the old publisher, copies the file, and starts the wiki on another Pi
- THEN the new Pi signs under a greater epoch with its own host node id and address, each Pi keeps its own transport identity, and every router shows the new target under the same name once the new epoch answers that router's nonce
- AND a delayed record from the old Pi is `stale`

#### Scenario: The old publisher was left running

- GIVEN the old Pi still publishes at epoch `e` and the new Pi starts at a greater epoch
- WHEN the old Pi's next record reaches its ingress router
- THEN that router returns `stale` and a conflict notice, the old publisher exits with `owner_conflict`, and routers show the new target

#### Scenario: Two copies start with the same epoch

- GIVEN two copies of one identity file started so that both chose epoch `e`, on two hosts with two targets
- WHEN a router receives valid records from both, in either order, at any sequence numbers, including after a partition heals
- THEN the key is contested and hidden on that router
- AND each ingress router sends its publisher a conflict notice and both publishers exit
- AND the service stays hidden until exactly one publisher is started and a record of a greater epoch is accepted

#### Scenario: Conflict is found before the stale filter

- GIVEN a router holding host A's record at `(e, 9)`
- WHEN a valid record from host B at `(e, 2)` arrives
- THEN the key is contested, although `(e, 2)` is lower than the held order

#### Scenario: Arrival order does not matter

- GIVEN router R1 hears host A then host B in epoch `e`, and router R2 hears B then A
- WHEN only A keeps sending for the next ten minutes
- THEN R1 and R2 are both contested for the whole time and neither shows the service

#### Scenario: A router that heard one host learns of the other

- GIVEN router R3 has heard only host A in epoch `e`, and router R1 is contested
- WHEN R1 broadcasts its evidence
- THEN R3 verifies both records and becomes contested
- AND if that broadcast is lost, R3 becomes contested on a later one, sent no more often than every 30 seconds while a publisher keeps renewing

#### Scenario: A lost conflict notice

- GIVEN a contested key whose publisher did not receive the first conflict notice
- WHEN the publisher sends its next record
- THEN its ingress router returns `contested` and another conflict notice

#### Scenario: Equal order, different bytes, one host

- GIVEN two valid records from one host at `(e, 5)` with different bytes, and a later record at `(e, 6)`
- WHEN a router receives the three in any order
- THEN it holds the `(e, 6)` record, and with only the first two it holds the one with the greater payload bytes
- AND the key is not contested

#### Scenario: A restored backup with a slow clock

- GIVEN an identity file whose stored epoch is lower than the one routers hold and a wall clock that is also behind
- WHEN the publisher starts
- THEN the ingress router returns `stale` with its current order, nothing is bridged, and the operator can restart with a higher floor

### Requirement: Single writer and durable epoch on the publisher

The publisher SHALL store the epoch in the service identity file with the secret key. Before reading that file it SHALL take an exclusive, non-blocking lock on a separate lock file beside it, which it SHALL NOT rename, replace or remove, and SHALL hold the lock until the process exits. A process that cannot take the lock SHALL exit with `identity_locked` without reading or changing the identity file and without sending. At each start the publisher SHALL take `max(stored epoch + 1, wall-clock seconds)`, or a higher operator-given floor, and SHALL make it durable before opening a network socket: write a temp file in the same directory, sync it, rename it over the identity file, and sync the directory. If any of these fails it SHALL exit with `identity_write_failed` and send nothing. The sequence SHALL start at 1 and increase by one per record. When the stored epoch is `u64::MAX`, or the sequence would exceed `u64::MAX`, the publisher SHALL exit with `counter_exhausted`; neither counter SHALL wrap.

#### Scenario: A second process before the first has written

- GIVEN a publisher that holds the lock and has not yet replaced the identity file
- WHEN a second publisher starts on the same file
- THEN the second exits with `identity_locked` before sending a record

#### Scenario: A second process after the rename

- GIVEN a publisher that has replaced the identity file by rename and is running
- WHEN a second publisher starts on the same path
- THEN the second exits with `identity_locked`, and the identity file is unchanged

#### Scenario: The epoch survives a crash

- GIVEN a publisher that has sent its first record of epoch `e`
- WHEN the device loses power and the publisher starts again
- THEN it reads a stored epoch of at least `e` and takes a greater one

#### Scenario: The epoch cannot be made durable

- GIVEN the temp-file write, the file sync, the rename or the directory sync fails
- WHEN the publisher starts
- THEN it exits with `identity_write_failed` and sends nothing

#### Scenario: A counter is exhausted

- GIVEN a stored epoch of `u64::MAX`, or a sequence at `u64::MAX`
- WHEN the publisher would take the next value
- THEN it exits with `counter_exhausted` and sends no record with a wrapped counter

### Requirement: Liveness comes only from an answered local challenge

A router SHALL keep, per approved key and in memory only, up to four outstanding nonces with their issue times and one `fresh_until`. When a router classifies a record as `accepted` and the record lists a nonce that this same router issued for that key and still holds, the router SHALL set `fresh_until` to the greater of its current value and that nonce's issue time plus 90 seconds, and SHALL delete the nonce. Nothing else SHALL set or extend `fresh_until`. A record that lists no nonce of this router SHALL NOT extend it. A `stale`, `duplicate` or `contested` record SHALL NOT extend it. A nonce SHALL expire 90 seconds after issue. A record of a greater epoch, the contested flag, and removal from the allowlist SHALL each clear `fresh_until` and the outstanding nonces.

Issue times and the present SHALL be read from one monotonic clock on the router that keeps counting while the router is suspended. The router SHALL NOT derive visibility from the arrival time of a record, from a wall clock, from any time or counter supplied by the publisher, or from another router's state.

A router SHALL issue a nonce for an approved key once at startup and once when the key is added; at once when it accepts a record while the key is not fresh; every 30 seconds while it has classified a record of the key as `accepted` or `duplicate` in the last 90 seconds; and every 5 seconds while, in that state, its newest nonce is unanswered. It SHALL NOT issue two nonces for one key less than 5 seconds apart, and SHALL NOT issue one for a contested key. A healthy publisher SHALL send a record every 30 seconds.

#### Scenario: A recording shows nothing

- GIVEN a router that has just started, or that never saw the recorded epoch, and a publisher that is dead
- WHEN a peer delivers a complete recorded run of genuine records at their original spacing, for any length of time, to one such router or to several at once
- THEN no router shows the service, and each router's challenges go unanswered

#### Scenario: The far AP is answered for itself

- GIVEN the AP3000 already shows the wiki and the m3000 has just started
- WHEN the m3000 receives the wiki's renewals
- THEN the m3000 keeps the wiki hidden until an accepted record lists a nonce the m3000 issued
- AND a record that answers only the AP3000's nonce changes nothing on the m3000

#### Scenario: Expiry is measured from the nonce

- GIVEN a router issued a nonce at its local time `t`
- WHEN an accepted record lists that nonce
- THEN `fresh_until` is `t` plus 90 seconds, whatever time the record arrived

#### Scenario: Unchallenged announcements never refresh

- GIVEN a service whose `fresh_until` is `t` plus 90 seconds
- WHEN valid renewals arrive every 30 seconds for ten minutes and none lists a nonce of this router
- THEN the router hides the service at `t` plus 90 seconds

#### Scenario: Renew, stop and recover

- GIVEN a service answering each router's nonce every 30 seconds
- WHEN the publisher stops, by clean shutdown or by crash
- THEN each router hides the target no later than 90 seconds after the publisher's last signature, by that router's clock, and DNS and the directory hide it together
- WHEN the owner resumes publication
- THEN the same name returns on each router after the new epoch answers that router's nonce

#### Scenario: A replay does not extend the window

- GIVEN a visible service whose publisher has stopped
- WHEN a peer replays the last record, or any earlier record, at any time
- THEN `fresh_until` is unchanged

#### Scenario: A delayed or withheld answer earns nothing extra

- GIVEN a router issued a nonce at time `t`, still retains it for the same epoch, and has no later freshness deadline
- WHEN the answering record is classified as accepted at 1 or 89 seconds after issue
- THEN `fresh_until` is `t` plus 90 seconds in both cases
- WHEN it is delivered 91 seconds later
- THEN it refreshes nothing

#### Scenario: Clock rates do not matter

- GIVEN a publisher whose clock runs 500 parts per million fast or slow, records delayed by 0 to 9 seconds each, and six hours of renewals with lost challenges and answers
- WHEN the router processes them
- THEN at every moment `fresh_until` is the issue time of the router's newest answered nonce plus 90 seconds and is never more than 90 seconds ahead of the router's clock

#### Scenario: A nonce works once, for its issuer only

- GIVEN a record listing a nonce
- WHEN it reaches a router that did not issue that nonce, or reaches the issuer a second time
- THEN it refreshes nothing there

#### Scenario: A lost round is retried

- GIVEN a visible service and a challenge or answer that is lost
- WHEN 5 seconds pass with the newest nonce unanswered
- THEN the router issues another, and the service stays visible if any nonce is answered before `fresh_until`

#### Scenario: Router restart

- GIVEN a visible service
- WHEN meshd restarts on one router
- THEN that router hides the service, issues a nonce once it has a backhaul or service-topic neighbor, and shows the service again only after the answer
- AND records older than the answering record are then `stale`

#### Scenario: Router suspend

- GIVEN a visible service
- WHEN the router is suspended for 120 seconds and resumes
- THEN the service is hidden on resume and is shown again only after a new answer

#### Scenario: Publisher restart

- GIVEN a visible service at epoch `e`
- WHEN the publisher restarts and a record of a greater epoch is accepted
- THEN each router hides the service until the new epoch answers that router's nonce, and a nonce issued before the change does not refresh the new epoch

### Requirement: Challenges cross APs over gossip

A router SHALL issue a challenge as an `EdgeServiceChallenge` message on the mesh topic carrying the service key and a 128-bit random nonce, and SHALL also send it with neighbor scope on its own service topic when that topic has a neighbor. A router that receives `EdgeServiceChallenge` from the backhaul SHALL send the nonce with neighbor scope on its service topic only when the publisher of its held record for that key is one of its current neighbors; any other router SHALL ignore it. The publisher SHALL answer by listing up to 16 pending nonces in an ordinary signed record. It SHALL send a record on each 30-second tick, and earlier when a nonce has been pending for 1 second and its previous record is at least 2 seconds old. The answering record SHALL travel as any record does: service topic, ingress checks, bridge, backhaul. Every router SHALL follow the same liveness rule; the ingress router SHALL NOT be fresh without its own answered nonce. No new socket, ALPN or topic SHALL be used between routers. A lost challenge or answer SHALL be recovered by the issuer's retry. A challenge SHALL confer nothing on its sender.

#### Scenario: The far AP's nonce reaches the Pi and returns

- GIVEN the Pi publishes through the AP3000 and the m3000 issues a nonce
- WHEN the AP3000 receives the challenge from the backhaul
- THEN it sends the nonce to its service-topic neighbors, the publisher's next record lists it, the AP3000 verifies and bridges that record, and the m3000 refreshes on it

#### Scenario: An old router sits between them

- GIVEN a router that cannot decode the new variants on the gossip path between the AP3000 and the m3000
- WHEN the m3000 challenges and the publisher answers
- THEN the challenge reaches the AP3000 and the record reaches the m3000

#### Scenario: Many routers challenge at once

- GIVEN seventeen routers issue nonces within one second
- WHEN the publisher answers
- THEN two records at least 2 seconds apart carry the seventeen nonces. A router refreshes only on an accepted answer to its own still-outstanding nonce. If the higher-sequence batch arrives first, the stale batch refreshes nothing; the affected router can recover with a later challenge and an accepted answer

#### Scenario: A router that is not the ingress does not relay

- GIVEN a router with service-topic neighbors but no held record whose publisher is among them
- WHEN it receives a challenge for the wiki key from the backhaul
- THEN it sends nothing on its service topic

#### Scenario: A forged challenge gains nothing

- GIVEN a mesh member that sends challenges for the wiki key
- WHEN the publisher answers them
- THEN the answers are ordinary records, no router that did not issue those nonces refreshes, and the relay and answering limits bound the extra records

### Requirement: Bounded state and overflow

Per approved key a router SHALL hold at most one record, two evidence records while contested, and four outstanding nonces, dropping the oldest nonce. It SHALL track only allowlisted keys. It SHALL consider at most 10 records per 5 seconds per forwarder on the service topic, SHALL relay at most 8 challenges per second per key with a queue of 32, and SHALL broadcast conflict evidence at most once per 30 seconds per key; excess SHALL be dropped. The service gossip instance SHALL refuse a message larger than 2048 bytes. The publisher SHALL hold at most 64 pending nonces, each for at most 30 seconds, and SHALL drop new arrivals beyond that. The router SHALL write no edge-service state to persistent storage. Each drop SHALL be logged with the key and a reason. An overflow SHALL reduce availability on the node at its limit and SHALL NOT make a service visible or put an unverified record on the mesh topic.

#### Scenario: A forwarder floods records

- GIVEN one neighbor delivering 50 records in 5 seconds
- WHEN the router processes them
- THEN at most 10 are considered, the rest get `rate`, and records delivered by other neighbors are unaffected

#### Scenario: A challenge flood

- GIVEN 200 challenges for one key arrive in one second
- WHEN the ingress router and publisher apply their limits
- THEN at most 8 are relayed that second, the queue holds at most 32, the publisher holds at most 64, and a dropped router is answered on its retry

#### Scenario: Nothing survives a restart

- GIVEN a router with visible services
- WHEN it reboots
- THEN no edge-service file other than the allowlist exists on flash and no service is visible until its publisher answers a new nonce

### Requirement: Owner-qualified name and reserved pattern

The canonical name SHALL be `s-` followed by the 16-character `https_label` of the service public key, as one label under `.mesh`. It SHALL depend on the key alone. The pattern `s-` plus 16 characters of `[a-z2-7]`, matched without regard to case, SHALL be reserved for this lane. `POST /api/name-claim`, the name-claim spool sweep, `POST /v0/publish`, `mjolnir-meshd publish`, and gossip apply of `ServicePublishV2` and `LeasedNamePublish` SHALL reject a name matching the pattern as `reserved`. An existing legacy entry matching the pattern SHALL be left stored and SHALL NOT be answered in DNS or listed in the directory. A pattern name SHALL be answered from edge records only: `A`, `SRV` and `TXT` for a visible service, NODATA for other types of a visible service, and NXDOMAIN for every type otherwise. When two approved keys with held records derive the same label, both SHALL be hidden. The friendly label SHALL NOT be a DNS name, and no shared short alias SHALL be claimed. Names outside the pattern SHALL keep their existing behavior.

#### Scenario: Two owners display the same friendly label

- GIVEN two approved service keys both publishing the label “Wiki”
- WHEN both are fresh on a router, in any order and after a partition
- THEN each owner-qualified name resolves to its own target and neither `wiki.mesh` nor any other shared name is created by these records

#### Scenario: The name survives a rename and a move

- GIVEN a visible wiki
- WHEN its label changes, its address changes, or it moves to another Pi with its identity file
- THEN its name is the same

#### Scenario: A legacy claim on the pattern is refused

- GIVEN an upgraded router
- WHEN a client claims `s-k3v7q2mhx4bnc6ta` through the name-claim API, the control API, or a legacy gossip record
- THEN the claim is rejected as `reserved`

#### Scenario: An existing legacy entry of that shape is suppressed

- GIVEN a legacy book restored from disk containing `s-k3v7q2mhx4bnc6ta`
- WHEN DNS is queried for it or the directory is read, with or without an edge record for that name
- THEN the legacy entry is neither answered nor listed, and it remains in the stored book

#### Scenario: Query types and case

- GIVEN a visible service
- WHEN it is queried as `S-K3V7Q2MHX4BNC6TA.mesh` for `A`, `SRV`, `TXT` and `AAAA`
- THEN `A`, `SRV` and `TXT` are answered and `AAAA` is NODATA
- WHEN the service is hidden
- THEN every type is NXDOMAIN

#### Scenario: Other names are untouched

- GIVEN edge services are present
- WHEN `hello.mesh`, `id.mesh`, a flat leased name, a scoped device name and an mDNS-style name are queried
- THEN each answers as it did before this change

### Requirement: Cross-AP service access

A service SHALL be visible on a router while its key is approved, a record is held, the key is not contested, its label is not contested, and the router's clock is before `fresh_until`. A router SHALL project a visible service into DNS and the directory from that one predicate, so the two agree. The directory row SHALL use the owner-qualified name as `name`, the signed address, port and scheme, and TXT `label`, `owner`, `owner_key`, `host`, and `app`/`path` when the record carries an app path. hello.mesh SHALL title such a row by its TXT `label` in Services and SHALL show the owner-qualified name beside it.

#### Scenario: A visitor opens the EdgeBox application

- GIVEN the Pi is behind the AP3000, its key is approved on both routers, and its address and port are reachable from a client on the m3000
- WHEN the Pi publishes and has answered the m3000's nonce
- THEN the m3000 resolves the name and lists the expected target, and opening it returns the Pi application's recognizable response
- AND the same holds after a Pi reboot with the same key and name, for an ordinary service and for a marked mini-app

#### Scenario: DNS and the directory agree at expiry

- GIVEN a visible service whose publisher has stopped
- WHEN `fresh_until` passes
- THEN the name is NXDOMAIN and the row is absent from the same instant

#### Scenario: Two Wikis are distinguishable

- GIVEN two visible services labelled “Wiki”
- WHEN a visitor opens Services on hello.mesh
- THEN two rows titled “Wiki” are shown, each with its own `s-….mesh` name and its own link

### Requirement: Mixed-fleet compatibility

The change SHALL append `EdgeServicePublish` at mesh gossip discriminant 16, `EdgeServiceChallenge` at 17 and `EdgeServiceConflict` at 18, and SHALL NOT alter an existing variant, struct, book file, mesh topic id or backhaul ALPN. A router that predates the variants SHALL skip them and SHALL keep running. A downgraded router SHALL be documented as losing the ingress, the lane and the reservation on that router. Stopping the publisher SHALL NOT be documented as lifting the reservation.

#### Scenario: An old reader meets the new variants

- GIVEN a decoder built before this change
- WHEN it receives any of the three new variants
- THEN it reports a decode error for that message and its receive loop continues

#### Scenario: Receivers before publisher

- GIVEN upgraded routers with an empty allowlist and no publisher
- WHEN the fleet runs
- THEN no edge service is visible, nothing is bridged from any service topic, and legacy names outside the reserved pattern behave as before

#### Scenario: Conflict on one service LAN persists after both publishers exit

- GIVEN two LAN publishers present valid conflicting records from different hosts in one approved key's epoch, and a third router misses the initial evidence
- WHEN both publishers exit and the third router reconnects while the ingress retains the pair
- THEN the ingress's periodic evidence makes the third router contested upon delivery without another publisher record. Neither record in the evidence extends visibility.

#### Scenario: A fifth retry evicts the oldest nonce

- GIVEN a router has four outstanding nonces and issues a fifth
- WHEN an answer to the evicted nonce arrives before its nominal deadline
- THEN it cannot extend freshness. A later accepted answer to a retained nonce can restore visibility, bounded by that nonce's issue time plus 90 seconds.
