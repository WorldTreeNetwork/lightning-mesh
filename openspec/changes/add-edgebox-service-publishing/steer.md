# Steering decision

2026-11-28. The operator selected **direct gossip publishing**. The Pi originates the mesh service records. Router-mediated signed HTTP leases remain available to other clients. Review ownership, renewal and name conflicts before activation. The field goal remains one real service reachable through the opposite AP after reboot.

## Confirmed by the operator

- The service signing key moves with the wiki. Each device keeps its own mesh identity.
- The canonical name is owner-qualified. Two owners may use the friendly label “Wiki”. Shared aliases such as `wiki.mesh` are deferred.
- Healthy publishers renew every 30 seconds. After 90 seconds without a fresh renewal, routers hide the service. Stopping the publisher simply stops renewals.
