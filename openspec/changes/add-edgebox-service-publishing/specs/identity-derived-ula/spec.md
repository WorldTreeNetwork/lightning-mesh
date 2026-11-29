## ADDED Requirements

### Requirement: Service ingress is not the backhaul endpoint

The daemon MAY run a second Iroh endpoint for client-LAN service publication, as specified by `edgebox-service-publishing`. That endpoint SHALL be a separate endpoint object with its own socket and its own protocol router. It SHALL bind only the router's own client gateway IPv4 address on `br-lan`. It SHALL NOT bind a wildcard address, the legacy ULA, a house `/128`, or any address on `br-mesh` or `mjolnir0`. It SHALL NOT enable relays, mDNS, or any other address lookup or publication. It SHALL NOT add a socket, an address candidate, or an ALPN to the backhaul endpoint, and every requirement on that endpoint in `ULA sits beside 10.254, not in iroh candidates` SHALL hold unchanged while it runs. Creating, closing, rebinding, or failing to bind the service ingress SHALL NOT close or rebind the backhaul endpoint and SHALL NOT drop its connection keys. Losing the legacy ULA SHALL close the backhaul endpoint as before and SHALL NOT by itself close the service ingress.

#### Scenario: Backhaul bind set is the same with the ingress running

- GIVEN `br-mesh` has this node's legacy ULA and `br-lan` has the gateway address `10.42.7.1`
- WHEN the daemon is running with the service ingress bound to `10.42.7.1:49738`
- THEN the backhaul endpoint's bound sockets are the legacy ULA, and the house `/128` when usable, exactly as without the ingress
- AND no backhaul candidate is in `10.42.0.0/16` or bound on `0.0.0.0`

#### Scenario: Ingress bind failure leaves the backhaul alone

- GIVEN the backhaul endpoint has open peer connections
- WHEN binding the service ingress fails, or the client gateway address changes and the ingress is rebound
- THEN the backhaul endpoint stays open with the same connection keys
- AND the ingress does not fall back to a wildcard bind and is retried on the next reconcile

#### Scenario: Losing the client gateway address closes only the ingress

- GIVEN both endpoints are open
- WHEN the gateway address leaves `br-lan`
- THEN the service ingress is closed and the backhaul endpoint is unchanged
