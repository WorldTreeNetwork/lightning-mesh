## ADDED Requirements

### Requirement: Key-qualified HTTPS origins

The system SHALL name HTTPS endpoints
`a-<app-key-label>.<mesh-label>.<zone>` (app hosts) and
`n-<node-key-label>.<mesh-label>.<zone>` (router front desks). Each label SHALL
be derived deterministically from the **owner authorization key** (app owner
Ed25519, or the node identity key for `n-` names), and `<mesh-label>` from the
house identity. The TLS leaf key SHALL be generated on the serving host and
SHALL NOT be that owner key. A certificate for the hostname SHALL be issued
only when an issuance authorization signed by the owner key binds
`csr_spki_sha256` of that leaf. A change of owner SHALL produce a different
hostname whenever the 80-bit labels differ. If two distinct owner keys map to
the same 16-character label, AliasTable and the issuance adapter SHALL fail
closed: serve neither name and write no challenge. `<zone>` SHALL default to
`mesh.worldtree.network` and SHALL be configurable per mesh.

#### Scenario: New owner, new origin

- GIVEN an app served at `https://a-<L1>.<M>.mesh.worldtree.network` by owner key K1
- WHEN ownership of that app moves to key K2 whose 80-bit label L2 ≠ L1
- THEN the app is served at `https://a-<L2>.<M>.mesh.worldtree.network` and no certificate for the old hostname is issued to K2

#### Scenario: Label collision fails closed

- GIVEN two verified records whose owner public keys differ but whose 80-bit labels are equal
- WHEN AliasTable or the issuance adapter evaluates either name
- THEN neither address is answered and no ACME challenge is written

#### Scenario: TLS key is not the owner key

- GIVEN an issuance authorization for `a-<L>.<M>.<zone>` signed by owner key K whose label is L, binding CSR SPKI H
- WHEN the host presents a TLS certificate whose SPKI hash is H
- THEN the hostname may be served; the TLS private key is not K

#### Scenario: Bring-your-own zone

- GIVEN a mesh configured with zone `net.example.org`
- WHEN a router front desk gets an HTTPS name
- THEN it is `n-<label>.<mesh-label>.net.example.org` and no request is made to `mesh.worldtree.network`

### Requirement: Offline local resolution of HTTPS names

Every node SHALL answer DNS for `<mesh-label>.<zone>` names from its local
responder without internet access, using only `mjolnir-https-alias:v1` records
whose owner signature it has verified against the full owner public key in the
payload. This change owns that record type (`ai0.9` does not). Signed bytes
SHALL be `mjolnir-https-alias:v1\n` plus compact JSON (UTF-8, no whitespace,
fixed key order, unescaped `/`, shortest-decimal integers). The node SHALL
forward to its responder, and exempt from DNS rebind protection, only the
suffix `<mesh-label>.<zone>`, never the parent zone. Names without a verified
owner-signed record SHALL NOT resolve locally. For one owner and FQDN, the
highest `seq` wins; equal `seq` with different payloads SHALL fail closed. A
tombstone (highest seq, `valid_until` in the past) SHALL stop answering that
owner+fqdn. The full owner public key SHALL remain in a per-label collision
set across expiry, tombstone, compaction and restart. Two different owner
keys for the same 16-character label SHALL fail closed.

#### Scenario: Internet unplugged

- GIVEN a verified record for `a-<L>.<M>.mesh.worldtree.network` pointing at a storage node
- WHEN every gateway loses internet
- THEN a client on the mesh still resolves the name to the storage node's mesh address

#### Scenario: Forged record

- GIVEN a record for an HTTPS name whose owner signature does not verify
- WHEN it reaches a node through gossip
- THEN that node does not answer DNS for the name from that record

#### Scenario: Parent zone not whitelisted

- GIVEN a mesh with label M
- WHEN dnsmasq configuration is reconciled
- THEN only `M.mesh.worldtree.network` is forwarded and rebind-exempt, not `mesh.worldtree.network`

### Requirement: Owner-authorized certificate issuance

A certificate for an HTTPS name SHALL be obtained with ACME DNS-01. The TLS
private key SHALL remain on the serving host and SHALL NOT be the owner
authorization key. The DNS adapter SHALL publish a challenge record only for a
`mjolnir-https-issuance:v1` authorization whose Ed25519 signature verifies
against the full owner public key the label derives from. Signed bytes SHALL be
the domain line `mjolnir-https-issuance:v1\n` plus compact JSON (UTF-8, no
whitespace, keys in this order, unescaped `/`, shortest-decimal integers):
`fqdn`, `txt_digest`, `acme_account`, `csr_spki_sha256`, `nonce`,
`expires_at`. The transport envelope SHALL be three LF lines:
`owner_pubkey=<64hex>`, `payload=<compact JSON>`, `sig=<128hex>`.
The adapter SHALL reject replayed nonces, expired authorizations, wrong-owner
signatures, FQDNs whose label is not derived from the signing key, CSRs
whose SPKI hash is not `csr_spki_sha256`, and any owner key whose 16-character
label collides with a retained key in the durable collision set. The system SHALL NOT issue or
distribute wildcard keys or share a TLS private key between hosts.

#### Scenario: Authorization for someone else's name

- GIVEN an issuance authorization for `a-<L>.<M>.<zone>` signed by a key whose label is not L
- WHEN it is submitted to the DNS adapter
- THEN no challenge record is written

#### Scenario: Wrong CSR public key

- GIVEN a valid owner signature for label L binding `csr_spki_sha256` H1
- WHEN the ACME CSR's SPKI hash is H2 ≠ H1
- THEN no challenge record is written and no certificate is issued

#### Scenario: Replayed authorization

- GIVEN an issuance authorization already used once
- WHEN it is submitted again before its expiry
- THEN no challenge record is written

#### Scenario: Offline host, online gateway

- GIVEN an app host with no internet and a gateway with internet
- WHEN the host's owner-signed authorization and CSR are relayed through the gateway
- THEN a certificate is issued and returned without the host's private key leaving the host

### Requirement: Honest renewal and expiry

Nodes SHALL renew HTTPS certificates aggressively. Whenever the issuer is
reachable through a gateway and the installed certificate is at least 7 days
old, a node SHALL obtain a replacement, whether or not the issuer's suggested
renewal window has opened, so that remaining offline validity stays near the
full certificate lifetime. A node SHALL renew sooner when the issuer's renewal
information (ARI) window for its certificate has opened, and at once when it
holds no unexpired certificate for its name. Renewal SHALL stay inside issuer
limits: a node SHALL obtain at most 3 certificates for one name in any rolling
7 days, SHALL back off after a failed attempt (15 minutes, doubling to at most
12 hours), and SHALL wait at least as long as an issuer's `Retry-After`.
Failing to reach the issuer at all SHALL NOT be reported as a renewal failure.
Nodes SHALL use the CA's default 90-day-class profile. The issuer's directory
URL SHALL be configuration, so a mesh can use a second issuer.
Nodes SHALL publish each name's certificate expiry and renewal state
(`ok`, `due`, `failing`, `expired`) in the directory. hello.mesh SHALL display
each name's remaining validity and state. A 6-day-class short-lived profile
SHALL NOT be used. hello.mesh SHALL NOT link an HTTPS name whose certificate has
expired as if it were valid. A renewed certificate SHALL be installed as a
matching key and chain and served by the node's TLS listener without a manual
step.

#### Scenario: Renewed at a week old

- GIVEN a name whose 90-day certificate was issued 7 days ago and a gateway with internet
- WHEN the node next checks
- THEN it obtains and installs a new certificate, although the issuer's suggested renewal window is weeks away

#### Scenario: Fresh certificate left alone

- GIVEN a name whose certificate was issued 2 days ago and whose ARI window has not opened
- WHEN the node checks with a gateway online
- THEN it requests no certificate

#### Scenario: Issuer asks early

- GIVEN a name whose certificate was issued 2 days ago and whose ARI window has opened
- WHEN the node checks with a gateway online
- THEN it obtains a replacement without waiting for the 7-day floor

#### Scenario: Issuer limits respected

- GIVEN a node that has obtained 3 certificates for one name in the last 7 days
- WHEN it has no usable certificate and a gateway is online
- THEN it requests no certificate until the oldest of those is 7 days old

#### Scenario: Offline is not failing

- GIVEN a name whose certificate is older than 7 days and no gateway with internet
- WHEN the node checks
- THEN it requests nothing, records no failure, and the name is not shown as `failing`

#### Scenario: Months offline

- GIVEN a name whose certificate has 10 days left and no gateway with internet
- WHEN a visitor opens Services
- THEN the name shows "10 days of HTTPS left offline"

#### Scenario: Expired while offline

- GIVEN a name whose certificate expired during an outage
- WHEN a visitor opens Services
- THEN the name is labeled expired with how to renew, and no HTTPS link is presented as valid

### Requirement: Router HTTPS front desk

Each router SHALL serve its front desk over TLS at its own
`n-<node-key-label>.<mesh-label>.<zone>` origin, using a certificate key that
never leaves the router and survives sysupgrade. The router SHALL continue to
serve walk-up `http://hello.mesh` unchanged. A router SHALL NOT serve another
router's HTTPS origin.

#### Scenario: Walk-up still works

- GIVEN a router with a valid HTTPS front desk
- WHEN a visitor types `http://hello.mesh`
- THEN the plain-HTTP front desk loads as before

#### Scenario: Wrong router

- GIVEN routers R1 and R2
- WHEN a TLS connection for R1's `n-` hostname reaches R2
- THEN R2 does not present a certificate for R1's hostname
