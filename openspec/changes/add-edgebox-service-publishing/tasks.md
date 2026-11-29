# Tasks

- [ ] Compare the service-v2 and leased-name receive, merge, replay and projection paths; specify signed fields, DNS-safe owner qualification, duplicate-key ordering during host migration, freshness validation and mixed-fleet rollout in the design before activation.
- [ ] Fresh advise after preparation
- [ ] Implement the reviewed codec and receiver rules with fixtures covering forwarding, changed fields, duplicates, stale and out-of-order records, partition/rejoin, portability between two transport identities, two owners with the same friendly label, 30-second renewal and 90-second expiry, legacy namespace collisions and mixed versions.
- [ ] Add the explicit publisher role with safe key provisioning, local service health, peer bootstrap, bounded renewals and operator/agent diagnostics; preserve passive observer behavior and decode the selected record there.
- [ ] Exercise real gossip endpoints and the router projection; distinguish local send, remote acceptance and reachable service. Verify DNS, Services and Apps agree on each owner-qualified target.
- [ ] Supply an unprivileged Raspberry Pi boot recipe. On authorized hardware record opposite-AP reachability, full owner, DNS/directory and actual client response, then stale fade and same-owner recovery after reboot.
