## ADDED Requirements

### Requirement: Explicit, direct publication

The publisher SHALL originate records for its configured service on the gossip overlay under a durable owner identity. A node running only the observer SHALL originate no service records. Publication SHALL work without submitting an HTTP name claim.

#### Scenario: Start with one reachable gossip peer
- GIVEN a healthy Pi-hosted service and a reachable bootstrap peer
- WHEN the operator starts publishing
- THEN an independent peer receives the Pi-originated record and a compatible router can project the advertised target.
- WHEN peers are unavailable
- THEN the operator can distinguish disconnection from successful delivery.

### Requirement: Verified ownership, freshness and convergence

Before implementation the reviewed contract SHALL define verifiable ownership, signed coverage, ordering, freshness and namespace arbitration. Receivers SHALL enforce that contract before accepting records into discoverable state. Replay, forwarding and relay of another owner's record SHALL convey no new publishing authority.

#### Scenario: Renew, stop and restart
- GIVEN an accepted service under a durable key
- WHEN its owner renews while healthy, stops renewing, then restarts
- THEN it stays visible through healthy renewals, fades within the agreed window, and can resume under the same identity subject to the agreed reclaim rule.
- WHEN an old record is replayed
- THEN it cannot extend freshness or reverse a newer accepted owner decision.

#### Scenario: Competing owners and mixed versions
- GIVEN two publishers claiming the same name, or a collision with an existing publication path
- WHEN compatible routers receive the same records in different orders and reconnect after a partition
- THEN their DNS and directory agree on the reviewed outcome, and the operator can identify a lost claim.
- THEN legacy readers and existing HTTP and router-owned publishers retain their documented behavior under the reviewed compatibility policy.

### Requirement: Cross-AP service access

A compatible router SHALL project the accepted web service into the existing hello.mesh visitor surface with its advertised address, port, scheme and optional app path.

#### Scenario: A visitor opens the EdgeBox application
- GIVEN the Pi is behind the AP3000 and its address and port are reachable from a client on the m3000
- WHEN the Pi publishes
- THEN the observer reports the owner and record, the m3000 resolves and lists the expected target, and opening it returns the Pi application's recognizable response.
- THEN the same checks succeed after Pi reboot with the same owner and name. Cover an ordinary service and a marked mini-app.
