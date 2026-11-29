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

#### Scenario: Move the wiki to a replacement Pi
- GIVEN a wiki with a persistent service key and an owner-qualified canonical name
- WHEN the operator stops the old publisher, transfers the service key and starts the wiki on another Pi
- THEN the new Pi signs for the same canonical name using its new target address. Each Pi retains its own transport identity. Compatible receivers converge on the current target despite delayed old announcements.

#### Scenario: Renew, stop and recover
- GIVEN a healthy service renewing every 30 seconds
- WHEN 90 seconds elapse without a fresh valid renewal
- THEN DNS and the hello.mesh directory hide the target. Clean shutdown and crashes both use this expiry behavior.
- WHEN a peer replays the previous announcement
- THEN it cannot restart the freshness window.
- WHEN the owner resumes healthy publication
- THEN a fresh renewal restores the same canonical name.

#### Scenario: Two owners display the same friendly label
- GIVEN two service keys independently publishing “Wiki”
- WHEN compatible routers receive both records, including after reordering or a partition
- THEN both owner-qualified names resolve to their respective targets, and hello.mesh displays both with their friendly label and distinguishable destinations.
- THEN neither record claims a shared short alias. Existing HTTP and router-owned names retain their documented behavior.

### Requirement: Cross-AP service access

A compatible router SHALL project the accepted web service into the existing hello.mesh visitor surface with its advertised address, port, scheme and optional app path.

#### Scenario: A visitor opens the EdgeBox application
- GIVEN the Pi is behind the AP3000 and its address and port are reachable from a client on the m3000
- WHEN the Pi publishes
- THEN the observer reports the owner and record, the m3000 resolves and lists the expected target, and opening it returns the Pi application's recognizable response.
- THEN the same checks succeed after Pi reboot with the same owner and name. Cover an ordinary service and a marked mini-app.
