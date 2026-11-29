## ADDED Requirements

### Requirement: Explicit, direct publication

`mjolnir-node publish` SHALL originate signed records for its one configured service under a durable service key and SHALL deliver them to a router's service ingress. Publication SHALL NOT submit an HTTP name claim or any other HTTP request to publish. A node running only `listen` SHALL originate no service record and SHALL open no ingress session. The publisher SHALL NOT join the mesh gossip topic. It SHALL never create a service key implicitly. It SHALL report a record as sent, as accepted by the ingress router, and as projected by the local router as three separate events, and SHALL NOT report remote success from a local send.

#### Scenario: Start behind one router

- GIVEN a healthy Pi-hosted service, an approved service key, and a configured ingress router that is the Pi's gateway
- WHEN the operator starts publishing
- THEN the router returns `accepted` for the record, broadcasts the same signed bytes on gossip, and the publisher reports `sent`, then `verdict accepted`
- AND the publisher reports `projected` only after its own owner-qualified name resolves to its own address at its gateway

#### Scenario: No ingress reachable

- GIVEN no configured ingress router completes a handshake
- WHEN a renewal tick fires
- THEN nothing is sent, the publisher reports `disconnected`, and it redials with backoff

#### Scenario: Unhealthy service stops advertising

- GIVEN the local TCP probe of the configured address and port fails
- WHEN a renewal tick fires or a challenge arrives
- THEN no record is sent and the challenge is not answered

#### Scenario: The observer stays passive

- GIVEN a node running `mjolnir-node listen`
- WHEN it runs for any length of time
- THEN it originates no service record and no challenge

### Requirement: Service-only client-LAN ingress

A router SHALL accept service publication on a dedicated Iroh endpoint bound to its own client gateway address, UDP port 49738. That endpoint SHALL serve exactly one ALPN, `mjolnir/edge-publish/1`. It SHALL NOT serve gossip, the tunnel protocol, the capability protocol, or any other mesh protocol, and the backhaul endpoint SHALL NOT serve `mjolnir/edge-publish/1`. After the handshake the router SHALL close any connection whose remote address is outside its own client `/24`, or is the gateway address, before reading a frame. A session SHALL carry only publication frames: records from the publisher, and verdicts, challenges and conflict notices from the router. No gossip message other than `EdgeServiceChallenge` nonces for the session's own key SHALL reach a publisher through it. The router SHALL hold at most one session per service key and at most 16 sessions, SHALL refuse a connection beyond that with `busy`, SHALL close a session whose first frame is not an accepted record within 5 seconds, and SHALL close a session with no accepted record for 120 seconds.

#### Scenario: General mesh protocols are refused on the ingress

- GIVEN a client on the router's LAN
- WHEN it dials the ingress address with the gossip ALPN, the tunnel ALPN, or the capability ALPN
- THEN each handshake fails and no gossip, tunnel or capability handler runs

#### Scenario: The edge protocol is refused on the backhaul

- GIVEN a mesh peer on `br-mesh`
- WHEN it dials the backhaul endpoint with `mjolnir/edge-publish/1`
- THEN the handshake fails

#### Scenario: A client on another AP cannot use this ingress

- GIVEN a device whose address is in another router's client `/24`
- WHEN it completes a handshake with this router's ingress
- THEN the router closes the connection before reading a frame and broadcasts nothing

#### Scenario: A session that publishes nothing is closed

- GIVEN a LAN client that opens a session and sends no accepted record
- WHEN 5 seconds pass
- THEN the router closes the session

#### Scenario: The session table is full

- GIVEN 16 open sessions for 16 approved keys
- WHEN a publisher for a seventeenth key connects
- THEN it is refused with `busy` and the 16 sessions are unaffected

### Requirement: Approved service keys

A router SHALL admit a record only when its service key is listed in that router's `/etc/mjolnir/edge-service-keys`. Each entry is one line of 64 lowercase hex characters, optionally followed by whitespace and a comment. A missing or unreadable file SHALL mean no key is approved. A malformed line SHALL be skipped and logged without affecting other lines. Only the first 64 valid distinct keys in file order SHALL count. The router SHALL re-read the file within 30 seconds of a change and on `SIGHUP`, without a restart. Removing a key SHALL, on that reload, drop the key's record and liveness state, hide the service, close the key's ingress session, and reject its later records as `not_approved`. The allowlist SHALL NOT be learned from gossip, from a publisher, or from another router. A router SHALL apply its own allowlist to records from gossip exactly as to records from its ingress.

#### Scenario: The wiki key is provisioned first

- GIVEN the wiki public key is in the allowlist on the AP3000 and the m3000
- WHEN the wiki publishes behind the AP3000 and both routers have anchored it
- THEN both routers show it

#### Scenario: An unapproved key is never visible

- GIVEN a correctly signed record under a key in no allowlist
- WHEN it arrives at an ingress or from gossip
- THEN the ingress returns `not_approved` and broadcasts nothing, and no router answers its name or lists it

#### Scenario: A router without the key does not show it

- GIVEN the key is approved on the AP3000 only
- WHEN the wiki publishes
- THEN the AP3000 shows it and the m3000 answers NXDOMAIN and lists nothing

#### Scenario: Removing a key hides the service

- GIVEN a visible wiki
- WHEN the operator removes its key from one router's file
- THEN within 30 seconds that router hides the service, closes its session if it holds one, and issues no further challenge for it
- AND other routers are unchanged

#### Scenario: A missing file approves nothing

- GIVEN the allowlist file is absent, or holds 70 valid keys
- WHEN records arrive
- THEN with no file every record is rejected, and with 70 keys the last six are rejected and logged

### Requirement: Signed record, verified at every router

A record SHALL be the twelve-line `mjolnir-edge-service:v1` payload and an Ed25519 signature by the service key over the payload bytes as carried. The payload SHALL be canonical: a receiver rebuilds it from the parsed fields and requires byte equality. It SHALL be at most 1024 bytes. Its target address SHALL be a client-LAN host, `10.42.x.y` with `y` not 0, 1 or 255. The signature SHALL cover every field a router projects: service key, order, host node id, address, port, scheme, app path and label. The DNS name SHALL be derived from the service key and SHALL NOT be carried.

Before broadcasting, the ingress router SHALL check, in order: sizes, canonical form and field rules, allowlist, signature, that the signed host node id equals the session's authenticated remote endpoint id, that the signed address equals the session's remote address, and that the record is strictly newer than the one it holds. On any failure it SHALL return the verdict and SHALL broadcast nothing. On success it SHALL broadcast `EdgeServicePublish` with the payload and signature bytes unchanged. A router SHALL NOT sign, alter, or re-broadcast a record at any other time.

Every router that receives `EdgeServicePublish` from gossip SHALL repeat the size, canonical, allowlist, signature and order checks against its own state before using the record. Forwarding or relaying a record SHALL convey no authority.

#### Scenario: A changed field fails everywhere

- GIVEN a valid record
- WHEN any one of its fields, including the answered nonces, is altered in transit
- THEN the ingress router and every gossip receiver reject it

#### Scenario: A publisher announces another device's address

- GIVEN a publisher at `10.42.7.23` with an approved key
- WHEN it sends a correctly signed record whose address is `10.42.7.40`
- THEN the ingress router returns `wrong_address` and broadcasts nothing

#### Scenario: A record names a different host

- GIVEN a session authenticated as endpoint id A
- WHEN it sends a correctly signed record whose host node id is B
- THEN the ingress router returns `wrong_host` and broadcasts nothing

#### Scenario: A non-canonical payload is refused

- GIVEN a payload with a trailing newline, a leading zero, uppercase hex, 13 lines, or 1025 bytes
- WHEN any router receives it
- THEN it is rejected as `bad_format`

#### Scenario: The far router verifies again

- GIVEN the m3000 has the key approved and the AP3000 forwarded a record
- WHEN the m3000 receives it from gossip
- THEN the m3000 checks form, allowlist, signature and order itself before holding it

### Requirement: Ordering, copied keys and equal order

A record SHALL be newer than another under the same key when its `(epoch, seq)` is lexicographically greater. The publisher SHALL store the epoch in the service identity file with the secret key, SHALL hold an exclusive lock on that file for the life of the process, and at each start SHALL take `max(stored epoch + 1, wall-clock seconds)`, or a higher operator-given floor, and persist it before sending. A router SHALL hold, in memory only, the newest record per approved key and the host node id first accepted for that record's epoch.

A record with a greater order SHALL replace the held one. An identical record SHALL be `duplicate` and a lower order SHALL be `stale`; neither SHALL change any state. A record with the held order and different bytes, or with the held epoch and a different host node id at any `seq`, SHALL mark the key contested. A contested key SHALL be hidden. It SHALL stop being contested when 90 seconds pass with no contesting record or when a record with a greater epoch is accepted.

An ingress router that sees a valid record under a session's key from a different host, with an epoch greater than or equal to the session's, SHALL send that signed record to the session as a conflict notice. A publisher SHALL verify the notice's signature under its own key and, when the notice's epoch is greater than or equal to its own and its host differs, SHALL stop publishing, report `owner_conflict`, and exit with a distinct status.

#### Scenario: Move the wiki to a replacement Pi

- GIVEN a wiki with a service identity file and an owner-qualified name
- WHEN the operator stops the old publisher, copies the file, and starts the wiki on another Pi
- THEN the new Pi signs under a greater epoch with its own host node id and address, each Pi keeps its own transport identity, and every router that anchors the new epoch shows the new target under the same name
- AND a delayed record from the old Pi is `stale`

#### Scenario: The old publisher was left running

- GIVEN the old Pi still publishes at epoch `e` and the new Pi starts at a greater epoch
- WHEN the old Pi's ingress router receives the new record
- THEN that router sends the old publisher a conflict notice, the old publisher exits with `owner_conflict`, and routers show the new target

#### Scenario: Two copies start with the same epoch

- GIVEN two copies of one identity file started so that both chose epoch `e`, on two hosts with two targets
- WHEN a router receives valid records from both, in either order, including after a partition heals
- THEN the key is contested and hidden on that router
- AND both publishers receive a conflict notice and exit
- AND the service stays hidden until exactly one publisher is started and anchors a greater epoch

#### Scenario: Equal order, different bytes

- GIVEN a router holding a record at `(e, 5)`
- WHEN a valid record at `(e, 5)` with different bytes arrives
- THEN the key is contested, whichever of the two arrived first

#### Scenario: Two processes on one identity file

- GIVEN a publisher running on an identity file
- WHEN a second publisher starts on the same file
- THEN the second exits with `identity_locked` before sending a record

#### Scenario: A restored backup with a slow clock

- GIVEN an identity file whose stored epoch is lower than the one routers hold and a wall clock that is also behind
- WHEN the publisher starts
- THEN the ingress router returns `stale` with its current order, nothing is broadcast, and the operator can restart with a higher floor

### Requirement: Liveness needs an answered local challenge

A router SHALL show a service only while it holds an anchor for the held record's epoch. A router SHALL obtain an anchor only from an accepted record that lists a nonce which that same router created, at most 10 seconds earlier, and has not used. The anchor candidate SHALL be the router's monotonic time at nonce creation minus the record's signed `run_ms`. The anchor SHALL be the greatest candidate for the epoch obtained within the last 30 minutes. For each accepted record of the anchored epoch the router SHALL set `fresh_until` to the greater of its current value and `min(anchor + run_ms, now) + 90 s`. The router SHALL NOT derive visibility from the arrival time of a record, from a wall clock, or from another router's state. All of this state SHALL be in memory only.

A router SHALL issue a challenge for an approved key at startup, when the key is added, when it accepts a record whose epoch has no anchor, and when its newest candidate is older than 10 minutes while records still arrive; at most once per 10 seconds per key, and never for a contested key. A healthy publisher SHALL renew every 30 seconds. A record of a new epoch SHALL clear the anchor and `fresh_until` until the new epoch is anchored.

#### Scenario: A recording shows nothing

- GIVEN a router that has just started, or that never saw the recorded epoch, and a publisher that is dead
- WHEN a peer delivers a complete recorded run of genuine records at their original spacing, for any length of time, to one such router or to several at once
- THEN no router shows the service, and each router's challenges go unanswered

#### Scenario: The far AP anchors for itself

- GIVEN the AP3000 already shows the wiki and the m3000 has just started
- WHEN the m3000 receives the wiki's renewals
- THEN the m3000 keeps the wiki hidden until a record lists a nonce the m3000 issued
- AND the AP3000's anchor is not used by the m3000

#### Scenario: Renew, stop and recover

- GIVEN an anchored service renewing every 30 seconds
- WHEN renewals stop, by clean shutdown or by crash
- THEN each router hides the target no later than 90 seconds after the last signing time it can prove, and DNS and the directory hide it together
- WHEN the owner resumes publication
- THEN the same name returns after each router anchors the new epoch

#### Scenario: A replay does not extend the window

- GIVEN an anchored service whose publisher has stopped
- WHEN a peer replays the last record, or any earlier record, at any time
- THEN `fresh_until` is unchanged

#### Scenario: A delayed answer earns nothing extra

- GIVEN a router issued a nonce at time `t`
- WHEN the answering record is delivered 1 second later, or held back and delivered 9 seconds later
- THEN `fresh_until` is the same in both cases
- WHEN it is delivered 11 seconds later
- THEN it yields no anchor

#### Scenario: A withheld renewal earns nothing extra

- GIVEN an anchored service and a renewal signed at publisher time `r`
- WHEN a peer withholds that renewal for 60 seconds after the publisher died and then delivers it
- THEN `fresh_until` is at most the proven signing time of `r` plus 90 seconds, as if it had arrived at once

#### Scenario: A nonce works once, for its issuer only

- GIVEN a record listing a nonce
- WHEN it reaches a router that did not issue that nonce, or reaches the issuer a second time
- THEN it yields no anchor there

#### Scenario: Router restart

- GIVEN a visible service
- WHEN meshd restarts on one router
- THEN that router hides the service, issues a challenge once it has a gossip neighbor or the key's session, and shows the service again only after the answer
- AND records older than the answering record are then `stale`

#### Scenario: Publisher restart

- GIVEN a visible service at epoch `e`
- WHEN the publisher restarts and sends a record of a greater epoch
- THEN each router hides the service until it anchors the new epoch, and does not carry the old epoch's `fresh_until` onto the new target

#### Scenario: Late join and extreme values

- GIVEN a router whose monotonic clock reads less than the record's `run_ms`, or a record whose `run_ms` is `u64::MAX`
- WHEN the record is processed
- THEN the arithmetic neither overflows nor panics, a negative offset is accepted, and `fresh_until` never exceeds now plus 90 seconds

#### Scenario: An old anchor expires

- GIVEN an anchored service whose re-challenges have gone unanswered
- WHEN the newest candidate is 30 minutes old
- THEN the router hides the service even if records still arrive

### Requirement: Challenges cross APs over gossip

A router SHALL issue a challenge as an `EdgeServiceChallenge` gossip message carrying the service key and a 128-bit random nonce, and SHALL also write it to the key's ingress session when it holds one. A router that receives such a message and holds an ingress session for that key SHALL write the nonce to that session; any other router SHALL ignore it. The publisher SHALL answer by listing up to 8 nonces in an ordinary signed record, at most one answering record per second, and that record SHALL return through the ingress checks and gossip like any renewal. No new socket, ALPN or topic SHALL be used between routers. A lost challenge or answer SHALL be recovered by the issuer's retry. A challenge SHALL confer nothing on its sender.

#### Scenario: The far AP's nonce reaches the Pi and returns

- GIVEN the Pi publishes through the AP3000 and the m3000 issues a nonce
- WHEN the AP3000 receives the challenge from gossip
- THEN it writes the nonce to the wiki's session, the publisher's next record lists it, the AP3000 verifies and broadcasts that record, and the m3000 anchors on it

#### Scenario: An old router sits between them

- GIVEN a router that cannot decode the new variants on the gossip path between the AP3000 and the m3000
- WHEN the m3000 challenges and the publisher answers
- THEN the challenge reaches the AP3000 and the record reaches the m3000

#### Scenario: Many routers start at once

- GIVEN nine routers issue nonces within one second
- WHEN the publisher answers
- THEN two records carry the nine nonces and every router anchors

#### Scenario: A forged challenge gains nothing

- GIVEN a gossip member that sends challenges for the wiki key
- WHEN the publisher answers them
- THEN the answers are ordinary renewals, no router that did not issue those nonces gains an anchor, and the forwarding and answering limits bound the extra records

### Requirement: Bounded state and overflow

Per approved key a router SHALL hold at most one record, two outstanding nonces and four anchor candidates, replacing the oldest. It SHALL track only allowlisted keys. It SHALL accept at most 10 records per 5 seconds per session and SHALL forward at most 8 challenges per second per session with a queue of 32; excess SHALL be dropped. The publisher SHALL hold at most 64 pending nonces and SHALL drop new arrivals beyond that. The router SHALL write no edge-service state to persistent storage. Each drop SHALL be logged with the key and a reason. An overflow SHALL reduce availability on the node at its limit and SHALL NOT make a service visible.

#### Scenario: A session floods records

- GIVEN a session sending 50 records in 5 seconds
- WHEN the router processes them
- THEN at most 10 are considered, the rest get `rate`, and other sessions are unaffected

#### Scenario: A challenge flood

- GIVEN 200 challenges for one key arrive in one second
- WHEN the ingress router and publisher apply their limits
- THEN at most 8 are forwarded that second, the queue holds at most 32, the publisher holds at most 64, and a dropped router anchors on its retry

#### Scenario: Nothing survives a restart

- GIVEN a router with visible services
- WHEN it reboots
- THEN no edge-service file other than the allowlist exists on flash and no service is visible until re-anchored

### Requirement: Owner-qualified name and reserved pattern

The canonical name SHALL be `s-` followed by the 16-character `https_label` of the service public key, as one label under `.mesh`. It SHALL depend on the key alone. The pattern `s-` plus 16 characters of `[a-z2-7]`, matched without regard to case, SHALL be reserved for this lane. `POST /api/name-claim`, the name-claim spool sweep, `POST /v0/publish`, `mjolnir-meshd publish`, and gossip apply of `ServicePublishV2` and `LeasedNamePublish` SHALL reject a name matching the pattern as `reserved`. An existing legacy entry matching the pattern SHALL be left stored and SHALL NOT be answered in DNS or listed in the directory. A pattern name SHALL be answered from edge records only: `A`, `SRV` and `TXT` for a visible service, NODATA for other types of a visible service, and NXDOMAIN for every type otherwise. When two approved keys with held records derive the same label, both SHALL be hidden. The friendly label SHALL NOT be a DNS name, and no shared short alias SHALL be claimed. Names outside the pattern SHALL keep their existing behavior.

#### Scenario: Two owners display the same friendly label

- GIVEN two approved service keys both publishing the label “Wiki”
- WHEN routers anchor both, in any order and after a partition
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

A router SHALL project a visible service into DNS and the directory from one predicate, so the two agree. The directory row SHALL use the owner-qualified name as `name`, the signed address, port and scheme, and TXT `label`, `owner`, `owner_key`, `host`, and `app`/`path` when the record carries an app path. hello.mesh SHALL title such a row by its TXT `label` in Services and SHALL show the owner-qualified name beside it.

#### Scenario: A visitor opens the EdgeBox application

- GIVEN the Pi is behind the AP3000, its key is approved on both routers, and its address and port are reachable from a client on the m3000
- WHEN the Pi publishes and the m3000 has anchored it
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

The change SHALL append `EdgeServicePublish` at gossip discriminant 16 and `EdgeServiceChallenge` at 17 and SHALL NOT alter an existing variant, struct, book file, topic id or backhaul ALPN. A router that predates the variants SHALL skip them and SHALL keep running. A downgraded router SHALL be documented as losing the ingress, the lane and the reservation on that router. Stopping the publisher SHALL NOT be documented as lifting the reservation.

#### Scenario: An old reader meets the new variants

- GIVEN a decoder built before this change
- WHEN it receives either new variant
- THEN it reports a decode error for that message and its receive loop continues

#### Scenario: Receivers before publisher

- GIVEN upgraded routers with an empty allowlist and no publisher
- WHEN the fleet runs
- THEN no edge service is visible and legacy names outside the reserved pattern behave as before
