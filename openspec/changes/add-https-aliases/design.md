# Design: HTTPS aliases under a delegated zone

## Decided upstream (not re-litigated here)

From steer 2026-09-15:
- zone `mesh.worldtree.network` plus bring-your-own
- apps **and** router front desks in this phase
- trust first, so this change depends on owner and issuer model plus signed
  records
- `ai0` governs trust

From the Astra-6 consult (accepted in the proposal):
- no shared or wildcard keys
- never recycle an origin across owners
- `classic` profile plus ARI
- CT names stay opaque
- Service Workers aren't custody

## Names

```
<key-label>.<mesh-label>.<zone>

<key-label>   16 characters, from the app owner key (app host: storage node,
              Pi, laptop) or from the router's node identity key (router
              front desk, mjolnir-hello)
<mesh-label>   8 characters, the house prefix
```

Apps and router front desks have the same shape. Amended 2026-12-20 by owner
steer (see "Owner steer 2026-12-20" below); the accepted shape had `a-` and
`n-` prefixes and an undecided mesh label.

- **`<key-label>`** is RFC 4648 base32 (lowercase, no padding, alphabet
  `a-z2-7`) of the first **80 bits** of BLAKE3 in key-derivation mode
  (`derive_key`) over the raw 32-byte Ed25519 public key: 16 characters. The
  context string is the role of the key:
  - `mjolnir/https/label/v1/node` for a router's node identity key
  - `mjolnir/https/label/v1/app` for an app owner key

  The role is in the hash input, so one 32-byte key used in both roles has
  two unrelated labels, and a node key and an app key meet on one name only by
  an 80-bit collision, which fails closed like any other. `v1` is the label
  scheme's version; a later scheme takes a new context and never reinterprets
  an old label. Key derivation mode also separates these labels from every
  plain `blake3(key)` in the system (the app ULA interface id is the first 64
  bits of exactly that hash, so the old undomained label published those bits
  in CT logs). 80 bits is collision-resistant for household-scale keys and
  short enough for a DNS label; a longer label does not buy a recycled origin
  (owner change already mints a new one).
- **A name does not say which role its key plays.** A verifier holds the full
  owner key from the signed record and accepts the name when its first label
  equals that key's node label or its app label. Nothing else about the name
  is trusted.
- **Labels are key-bound.** An owner change means a new label, so browser
  storage, approvals and cookies never carry over.
- **`<mesh-label>`** is the house prefix: the same lowercase base32 of the
  **40 bits** that follow the `fd` byte in the house ULA `/48`
  (`house_ula_prefix`), that is, the first five bytes of
  `blake3("mjolnir/house/ula/v1" || guild_id)` with the raw 32-byte guild id.
  40 bits is exactly 8 characters. The `fd` byte is constant and is left out.
  The label and the `/48` are two spellings of one value: a house whose
  prefix is `fd81:2b22:8aca::/48` has mesh label `qevsfcwk`.
  - A node derives it from the guild it is assigned to,
    `/etc/mjolnir/house-guild-id`, the same file that gives it its house
    `/128`. Nothing sets it by hand, and there is no override: a
    bring-your-own zone changes `<zone>`, and the house still has a guild.
  - A router's whole front desk name is composed on the router (see "Front
    desk name on the node"); the zone is the only setting.
  - A node with no guild file, or a malformed one, has no mesh label, so no
    HTTPS names.
  - 40 bits can collide between two houses, as the `/48` can. Two houses with
    one mesh label would each forward the same suffix to their own responder;
    names inside it still differ by key label, and no record or certificate
    can be obtained without the owner key. Not detected, not reallocated,
    same as the prefix.
- **Rejected alternatives:**
  - human-readable subdomains: they leak to CT logs and invite squatting
  - one label per mesh with wildcard certificates: it would copy the wildcard
    private key to every host
  - a role prefix in the name (`a-`, `n-`): the role is a fact about the key,
    so it belongs in the hash input, where it cannot be edited independently
    of the key
- **Not designed here, and not closed off:** global service names directly
  under the zone, replicas, and squatting. No verifier requires the second
  label to be a mesh label, and no parent-zone forward exists.

Worked examples (shared fixtures,
`hello-mesh-web/src/lib/https/fixtures/`):

| Input | Value |
|---|---|
| key `d75a9801…f707511a` (RFC 8032 test 1) as a node key | `c5vttf3657cgyshy` |
| the same key as an app key | `74m6o7vk72fhhy42` |
| guild id `11` × 32, house `/48` `fd81:2b22:8aca::/48`, bits `812b228aca` | `qevsfcwk` |
| that router's front desk in the project zone | `c5vttf3657cgyshy.qevsfcwk.mesh.worldtree.network` |

## Resolution (offline)

Today's precedent is `MESH_DNS_SERVER_LINE = "/mesh/127.0.0.1#5335"` plus the
`.mesh` rebind whitelist and `reconcile_dnsmasq_uci`
(`crates/mjolnir-mesh/src/bin/mjolnir-meshd.rs:6497–6559`).

- meshd adds exactly one more forward, `/<mesh-label>.<zone>/127.0.0.1#5335`,
  and exactly one more rebind-domain entry for that suffix. The parent zone is
  never forwarded or whitelisted.
- An `AliasTable` (a `NameTable` alongside `ServiceTable` and `LeasedNameTable`
  in `dns_responder.rs`) answers A (and later AAAA) records **only** from
  owner-signed records that every node has verified. Node-vouched addresses may
  be used, but the owner signature is what binds a label to a key.
- Public DNS for the zone serves only ACME TXT records. It never serves mesh A
  records, so private addresses don't leak and off-mesh lookups fail harmlessly.

## AliasTable record (`mjolnir-https-alias:v1`)

This change owns the resolution record. `ai0.9` is admin-record integrity and
may supply verify primitives; it does not own this type.

Signed bytes: domain line `mjolnir-https-alias:v1\n` plus **compact JSON**
(UTF-8, no whitespace, keys in this exact order, `/` unescaped, integers as
shortest decimal with no exponent and no leading zeros except `0`, strings
with only mandatory JSON escapes):

`{"owner_pubkey":"<64hex>","fqdn":"<fqdn>","addr":"<dotted-ipv4>","seq":<uint>,"valid_from":<unix>,"valid_until":<unix>}`

Ed25519 over those exact bytes. Transport envelope is three UTF-8 lines, LF,
no extra spaces:

```
owner_pubkey=<64 lowercase hex>
payload=<the compact JSON above, one line>
sig=<128 lowercase hex>
```

Consumers verify `sig` over `mjolnir-https-alias:v1\n`+payload against
`owner_pubkey`, and check the hostname label derives from that full key (as
its node label or its app label).
Highest `seq` for one `(owner_pubkey, fqdn)` wins. Equal `seq` with different
payloads: fail closed (serve neither). A record with `valid_until` in the past
is a tombstone (stops answering that owner+fqdn) but the **owner_pubkey stays
in the per-label collision set forever** (survives expiry, tombstone,
compaction, and process restart). A retained key reserves **both** of its
labels, node and app, whichever name it was first seen under, so the history
is a plain set of keys and reads the same after a restart. If a name's
16-character label is also a label of any other retained owner_pubkey, fail
closed: answer neither, issue neither.

## Issuance authorization

The host builds a CSR with a **host-local TLS key** (not the owner key). The
owner key (the app owner, or the node identity key for a router front desk) signs
canonical bytes:

Domain line `mjolnir-https-issuance:v1\n` plus **the same compact JSON rule**
(UTF-8, no whitespace, keys in this order, `/` unescaped, integers shortest
decimal):

`{"fqdn":"<fqdn>","txt_digest":"<b64url>","acme_account":"<url>","csr_spki_sha256":"<64hex>","nonce":"<32hex>","expires_at":<unix>}`

Transport envelope (three LF lines):

```
owner_pubkey=<64 lowercase hex>
payload=<the compact JSON above, one line>
sig=<128 lowercase hex>
```

`sig` is Ed25519 over `mjolnir-https-issuance:v1\n`+payload. FQDN v1 is ASCII
only. Implementation tests SHALL include golden signed-byte vectors and
malformed encodings (whitespace inserted, escaped solidus, leading-zero
integers). The adapter's collision set is the same durable per-label
owner_pubkey history as AliasTable.

- **The DNS adapter** verifies all of the following before writing
  `_acme-challenge.<fqdn>` TXT:
  - the signature against the **full** owner public key
  - that the 16-char label is that key's node label or app label, and no
    other retained key has it as either of its labels (fail closed)
  - `expires_at` in the future and ≤ 1 h from issue
  - nonce unseen
  - `fqdn` normalized and matches the label function
  - CSR SPKI hash equals `csr_spki_sha256`

  It keeps an append-only log. It holds no mesh authority and can be run by
  anyone (bring-your-own domain means your own adapter).
- **Courier.** The host may be offline. Any gateway with internet relays the
  signed authorization and polls ACME. Private keys never travel.
- **Automation.** An app host can hold a scoped, renewable issuance capability
  from the owner (per the household grant model) instead of asking the owner
  every renewal. That capability model belongs to `ai0.1`. This change consumes
  it.

## Renewal and display

- Let's Encrypt `classic` profile: 90 days today, 64 days from 2027-02-10, 45
  days from 2028-02-16.
- **Renew aggressively (Duke, 2026-12-20).** Remaining validity is offline
  runway, so a node renews once its certificate is **7 days old** whenever the
  issuer is reachable, not only inside the ARI window. ARI still matters one
  way: an opened window (for example ahead of a revocation) renews before the
  floor. The order names the certificate it replaces (`replaces`).
- **Inside issuer limits.** At most 3 certificates per name per rolling 7 days
  (Let's Encrypt allows 5 per exact identifier set; 2 stay free for a manual
  recovery). Failures back off from 15 minutes, doubling to 12 hours, which
  stays under 5 failed validations per hour. An issuer's `Retry-After` is
  honored. Unreachable is "offline", not a failure.
- The issuer directory URL is configuration with no built-in default. A
  profile is named only where the directory advertises it. External account
  binding is supported (ZeroSSL, Google Trust Services).
- The node publishes `not_after` per name in its directory projection.
  hello.mesh shows remaining validity and the renewal state (ok, due, failing,
  expired).
- **Never:**
  - the `shortlived` profile
  - asking users to bypass certificate warnings
  - silently falling back to HTTP on an `https://` link

## Router front desks

mjolnir-hello is `tiny_http` today, with no TLS. **Pin 3:** `tiny_http` plus
rustls (ring). Measure RAM, flash and handshake on one aarch64 fleet node
before calling that slice done. A separate terminator is fallback only if
that measurement fails the router budget.

The certificate key lives in `/etc/mjolnir/` next to the node secret, is never
exported, and is added to sysupgrade keep. Walk-up `http://hello.mesh` on :80
stays. Anycast is unchanged; each router's HTTPS front desk is its own origin.
Shared browser-keystore roaming across routers is lost by design; the installed
signer is the portable identity.

## Threats

| Threat | Answer |
|---|---|
| Someone gets a cert for another owner's name | The authorization signature must verify against the key the label derives from |
| Ingesting node forges a resolution record | AliasTable only uses records every consumer verifies (prerequisite) |
| DNS rebinding through the whitelisted suffix | The exception covers only `<mesh-label>.<zone>`; hello validates Host and SNI; `__Host-` cookies |
| Adapter compromised | It can deny or misissue DNS challenges, but can't obtain private keys. CT monitoring on the zone flags unexpected certs. Bring-your-own domain removes the dependency |
| Long offline expiry | Visible offline validity; renewal through any gateway; plain `.mesh` still works |
| CT name leakage | Labels are opaque key hashes, domain-separated from every other hash of the key. The mesh label is still correlatable, and it is the house ULA prefix in another spelling, so a CT log entry reveals a house's `/48` (accepted: a ULA prefix is not routable off the mesh) |
| A node key and an app key yield one name | The role is in the hash input, so this needs an 80-bit collision; the collision set covers both roles and fails closed |
| An app owner claims a router's front desk name (or the reverse) | The name must be a label of the signing key; a key cannot produce another key's label in either role |
| Node reassigned to another guild | Its mesh label, names and origins all change; see "Owner steer 2026-12-20" |

## Pins (activation 2026-09-15, decide-for-me)

Closes the four advise questions. Steer 2026-09-15 already decided zone and
HTTPS scope; these are the remaining implementation pins.

1. **Label.** 80-bit blake3 prefix, RFC 4648 base32 lowercase no padding
   (`a-z2-7`), 16 characters. Shared function, shared test vectors, used by
   meshd, mjolnir-hello and hello-mesh-web.
   **Amended 2026-12-20 (owner steer):** the hash is BLAKE3 key derivation
   with a per-role context, names carry no `a-`/`n-` prefix, and the mesh
   label is the 40-bit house prefix in the same base32 (8 characters). Bits,
   alphabet and length of the key label are unchanged. See "Names" and "Owner
   steer 2026-12-20".
2. **Resolution records vs `ai0.9`.** `ai0.9` is admin-record integrity.
   HTTPS alias **resolution** records (label → mesh address, owner-signed,
   verified by every consumer) stay in **this** change, as the b6j steer
   split it. Do not wait for a third sibling. AliasTable MUST refuse
   unverified records. Issuance authorization is also this change.
3. **Router TLS.** `tiny_http` with the `ssl-rustls` feature, rustls **ring**
   provider (already in mjolnir-hello for the mini-app fetcher). Measure RAM,
   flash and handshake on one aarch64 fleet node before calling the adapter
   slice done. A separate terminator is the fallback only if that measurement
   fails the router budget. Cert key in `/etc/mjolnir/`, sysupgrade-kept.
4. **Default adapter operator.** World Tree Network runs the convenience
   ACME DNS adapter for `mesh.worldtree.network` as **best-effort
   infrastructure**, not a mesh availability dependency. A mesh with no
   adapter (or a down adapter) still has `.mesh` HTTP and local AliasTable
   resolution. Bring-your-own zone means your own adapter. The adapter holds
   no mesh authority and no private keys.

## Owner steer 2026-12-20: name shape (amends pin 1)

Recorded for the next reviewer. The r3 accept (sol-arch-review, 2026-09-15)
covered `a-<label>` / `n-<label>` names with a plain `blake3(key)` label and a
mesh label "from the house identity" that nothing derived. Duke changed the
shape in conversation on 2026-12-20 (bead `mjolnir-mesh-b6j.1`, STEER
2026-12-20, items 2 and 3). This is an owner decision, not a review finding,
and it has **not** been through independent advise.

What changed:

1. **No `a-` / `n-` prefix.** Names are `<key-label>.<mesh-label>.<zone>`.
   The prefix had one real job: keeping a node key and an app key from
   yielding one name. That job moved into the hash input (per-role BLAKE3
   key-derivation context), where the role is bound to the key instead of
   being two editable characters beside it. Names are two characters shorter
   and one fixed shape.
2. **The mesh label is the house prefix.** 40 bits, 8 characters, derived
   from the guild a node is assigned to. One value now names a house in both
   its addresses and its HTTPS names, and no node needs a hand-set
   `mjolnir.https.mesh_label` (that UCI key is no longer read).

What did not change: 80 bits, the base32 alphabet, fail-closed collisions, the
durable collision history, both record formats and their signed bytes, the
exact-suffix forward and rebind exemption, and every negative test (forged
record, wrong key, collision, parent zone).

Consequences a reviewer should check:

- **Verifiers accept either role.** The signed records carry no role field
  (formats unchanged), so a verifier accepts a name whose label is the signing
  key's node label *or* app label. A key could always claim both of its own
  names (`a-L` and `n-L` before); it still can, and still no one else's.
- **The collision set covers both roles.** Each retained key reserves both of
  its labels. This is slightly stricter than before (two labels per key
  instead of one) and is what makes a cross-role collision fail closed.
- **No migration.** Nothing was deployed with the old shape and no
  certificate was ever issued for one, so the old form is removed outright:
  prefixed names and undomained labels are rejected, with tests.
- **Guild reassignment changes a node's names.** A router moved to another
  guild gets a new mesh label, so its front desk has a new hostname and a new
  browser origin. Storage, approvals, service workers and installed front
  desks on the old origin do not carry over; its certificate is for a name it
  no longer serves; alias records under the old suffix stop resolving on
  nodes that left that house. The same holds for an app host that moves. The
  key label does not change. This is stated, not solved: whether a move
  should keep the old name alive for a while, or tell visitors where the desk
  went, is open.
- **Follows the guild at runtime** (built 2026-12-20, see "Front desk name
  on the node"). A guild file written or changed while meshd runs moves the
  forwarded suffix within about 40 seconds, and the forward and rebind
  exemption of the house the node left are removed.
- **A router's own name is composed on the router** (built 2026-12-20, same
  section). It is no longer configuration, so the mesh label in it always
  matches the guild.

## Front desk name on the node (2026-12-20)

Closes the last hand-written step. Before this, `mjolnir.hello.tls_name` and
`fqdn` in the issuance config were typed by whoever provisioned a router, and
meshd reconciled the house suffix only at startup.

- **One function, one source.** `mjolnir_mesh::https_front_desk` holds
  `front_desk_name(node key, guild id, zone)` and `FrontDesk`, which reads
  the node identity seed (`/etc/mjolnir/secret`, meshd's `secret_file`), the
  guild file and the zone on every look. `mjolnir-hello` builds one
  `FrontDesk` from `--node-secret`, `--house-guild-file` and `--https-zone`
  and hands the same value to its TLS listener and to the issuance loop, so
  the two cannot disagree. The init script fills these from UCI
  (`mjolnir.meshd.secret_file`, `mjolnir.https.zone`); the zone is the one
  setting meshd and hello share.
- **How hello learns the node key and guild.** From the same two files meshd
  reads, not from a meshd runtime file: they are durable node facts on
  `/etc`, not daemon state, and hello already needs the seed, because the key
  that derives the name signs its issuance authorization. Reading them
  directly keeps hello iroh-free (default `mjolnir-mesh` features: the seed
  is decoded and the public key derived with `ed25519-dalek`) and keeps the
  front desk working while meshd restarts. The cost is that hello reads the
  node seed even when only serving TLS; it runs as root beside meshd, which
  holds the same file.
- **No guild, no name.** The guild is read first, so a node in no house never
  touches its seed. The TLS listener stays off and the issuance pass returns
  `NoName` without contacting an issuer or a DNS provider; it looks again
  every minute.
- **A guild appears or changes.** The next look has the new name. The TLS
  listener restarts on a name change and serves only a key and chain that
  are a pair and cover the current name, so after a move it stops serving the
  old name until the certificate for the new one is installed. The issuance
  loop requests that certificate (an installed certificate for another name
  does not count) and removes the old name's status record, including one
  written before a restart (any record under this node's key label).
- **No override.** Nothing needs one: the zone covers bring-your-own, and
  tests build a `FrontDesk` over temporary files. `--tls-name` (hidden) and
  `fqdn` survive only as checks, so a config written before this change fails
  loudly rather than serving or issuing a stale name: a value that is not the
  composed name keeps TLS off (`check_front_desk_name` says which part is
  wrong) and the pass returns `NameRefused` without issuing. `zone` and
  `owner_key_file` are no longer issuance config keys and are refused.
- **Suffix follows the guild.** meshd's `house_suffix_loop` reads the guild
  file every 20 seconds (`ANTI_ENTROPY_INTERVAL`) and asks `HouseSuffixWatch`
  whether to act: a new mesh label must be seen on two looks in a row, then
  the same idempotent `reconcile_dnsmasq_uci` startup runs adds the new
  forward and rebind exemption and deletes the old house's. A failed
  reconcile is retried on the next look. dnsmasq is restarted only when the
  house actually changed, as at startup.
- **Half-installed pairs.** `install` renames the key before the chain. The
  listener used to be able to restart on the new key with the old chain and
  restart again a moment later; it now waits out a pair that does not match,
  so one renewal is one restart (bead `mjolnir-mesh-7fj8`).

Proven: unit tests in `https_front_desk`, `https_alias`
(`HouseSuffixWatch`, left-house plan), `mjolnir-acme` `node` (no guild, guild
later, moved, restarted, refused names) and `mjolnir-hello` `tls` (listener
follows the guild); the daemon tests in the aarch64-musl cross container; and
the Pebble harness, where a node with no guild makes no attempt, is assigned a
guild, and is issued, installs, renews and serves the name it derived, with no
name written anywhere. Not proven on a real router.

## Live issuance: what is built and what is not (2026-12-20)

Built (`crates/mjolnir-acme`, wired into `mjolnir-hello --https-config`): the
case where **one machine is host, gateway and gate**. It makes the TLS key,
signs the authorization with the owner key it was given, runs the ACME order,
publishes the challenge through a locally configured DNS provider behind
`DnsChallengeGate`, installs the pair atomically, and the TLS listener reloads.
That fits a bring-your-own zone, where the owner's own DNS token lives on
their own gateway.

Not built, because the design does not decide them:

1. **Courier to adapter.** Who the adapter is was decided on 2026-12-20: the
   existing Mjolnir gateway (`WorldTreeNetwork/mjolnir`,
   `native/mjolnir_gateway`), which already holds the Cloudflare token for
   `worldtree.network`. No token goes on routers. What is still open is the
   contract between a mesh gateway and it. `AcmeClient::complete` takes an
   in-process gate, and there is no endpoint, wire format, abuse limit, or
   home for the adapter's nonce and owner-key history. Two shapes fit:
   - **Adapter as gate only.** The mesh gateway runs the ACME order (the
     transport in `mjolnir-acme`) and asks the Mjolnir gateway to publish one
     TXT for an envelope and CSR hash; the Mjolnir gateway runs
     `DnsChallengeGate` in front of its Cloudflare client. This is what the
     accepted design describes, and the adapter can do nothing but write a
     verified challenge. It needs one seam change here (complete against a
     remote publisher, not a local gate) and one endpoint there.
   - **Adapter as courier and gate.** The Mjolnir gateway also runs the order
     with its own ACME account; the mesh side sends a CSR, receives the
     challenge details, returns the signed envelope, and receives the chain.
     Routers then need no ACME client for the project zone, but the exchange
     is two round trips with order state held server-side, and every mesh
     shares one account's rate limits.
2. **Host to courier.** An offline host needs the prepared order's public
   details and returns a `CourierPayload`; the gateway returns the chain. The
   mesh transport for that exchange is undecided.
3. **Whose ACME account.** The authorization binds the account URL and key
   thumbprint. Per gateway (built), per mesh, or one held by the adapter
   changes who can be rate-limited and who can revoke.

