# Steering decision

2026-11-28. The operator selected **direct gossip publishing**. The Pi originates the mesh service records. Router-mediated signed HTTP leases remain available to other clients. Review ownership, renewal and name conflicts before activation. The field goal remains one real service reachable through the opposite AP after reboot.

## Confirmed by the operator

- The service signing key moves with the wiki. Each device keeps its own mesh identity.
- The canonical name is owner-qualified. Two owners may use the friendly label “Wiki”. Shared aliases such as `wiki.mesh` are deferred.
- Healthy publishers renew every 30 seconds. After 90 seconds without a fresh renewal, routers hide the service. Stopping the publisher simply stops renewals.

## Admission and freshness after independent review

- **Admission (operator).** The first release admits approved service signing keys only. Provision the wiki service public key first. Keep the client-LAN ingress dedicated to service publication. General mesh protocols stay off that ingress.
- **Freshness (operator).** A router starting without trustworthy time keeps the wiki hidden until the live publisher answers a fresh offline challenge. A recorded announcement alone cannot establish liveness. The portable service key, 30-second renewal and 90-second expiry decisions still apply.
- The selection resolves the policy questions in the first review. Wire details, receiver behavior and evidence for the isolation and freshness guarantees still require independent review.

## First broadcast

The operator selected Pi-first gossip. The Pi signs the wiki announcement and broadcasts it on an isolated service-only gossip topic. The ingress AP verifies the service key's approval and the announcement before bridging it onto the backhaul. General mesh gossip stays off the client LAN. This supersedes the AP-first session in the second design.
