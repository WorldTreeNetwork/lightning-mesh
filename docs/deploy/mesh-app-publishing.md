# Publishing an app on the mesh

**Bead:** `mjolnir-mesh-5ll`

> **Names in this doc.** `keyed` is a worked **example** name used throughout;
> nothing called `keyed.mesh` is deployed. The app actually running on the
> live mesh is `walkie-talkie.mesh`, which publishes itself through Lane 2
> (key-owned name).
>
> **Command name.** The on-router binary is **`mjolnir-meshd`**. Older design
> docs write `meshd publish`; there is no `meshd` alias on a node.

There are two ways a `.mesh` name reaches DNS: an **operator** SSHes into a
router and runs `mjolnir-meshd publish`, or an app **self-serves** a name it
owns by key (no SSH). Both are built. Pick the lane that fits your
deployment. Both end up resolving fleet-wide and listed in `hello.mesh`'s
Services panel.

User-facing, step-by-step version of this page:
[`docs-web/content/join/publish/01-publish-a-service.md`](../../docs-web/content/join/publish/01-publish-a-service.md).

## HTTPS names

Walk-up stays `http://hello.mesh`. Trusted names are key-qualified:
`<label>.<mesh-label>.mesh.worldtree.network`, the same shape for apps and
router front desks.

- `<label>` is 16 lowercase base32 characters: the first 80 bits of BLAKE3
  key derivation over the 32-byte Ed25519 public key, with context
  `mjolnir/https/label/v1/app` for an app owner key and
  `mjolnir/https/label/v1/node` for a router's node key. One key therefore
  has two different names, one per role, and an app can never land on a
  router's name.
- `<mesh-label>` is 8 lowercase base32 characters: the 40 bits that follow
  `fd` in the house ULA `/48`. A router derives it from
  `/etc/mjolnir/house-guild-id`; nothing sets it by hand, and a router with
  no guild has no HTTPS names. `mjolnir-meshd` follows the file while it
  runs (looked at every 20 s, acted on once a change has held for two
  looks): it forwards and rebind-exempts the new house's suffix and removes
  the one the router left, without a restart. A router moved to another
  guild gets a new mesh label, so new names and new browser origins.
- A router's own front desk name is composed on the router by
  `mjolnir-hello` from its node identity seed, its guild and the zone, and
  the same value drives its TLS listener and its certificate issuance. No
  one types it; `mjolnir.hello.tls_name` is gone.

A house may use its own zone (`uci set mjolnir.https.zone=...`); that is the
only HTTPS naming setting, and meshd and mjolnir-hello both read it. The TLS private key stays on the host;
there is no shared or wildcard key. `.mesh` names remain the friendly
discovery names, and a browser warning on a `.mesh` HTTPS address is still
expected.

When a certificate record is published, Services can show remaining HTTPS
days and the states `ok`, `due`, `failing`, and `expired`. An expired name
is not offered as a valid link. This does not establish production Let's
Encrypt or fleet HTTPS deployment. The aarch64 RAM, flash, and handshake
measurement has not been done.

## Lane 1 — operator publish (works today)

### How it works

`mjolnir-meshd publish` / `mjolnir-meshd unpublish` (the `Command::Publish` /
`Command::Unpublish` subcommands in `crates/mjolnir-mesh/src/bin/mjolnir-meshd.rs`)
are thin localhost HTTP clients: they `POST` to `127.0.0.1:5380` on the
router's own running `mjolnir-meshd`, and never touch CRDT state directly.
The control API only binds loopback — you must run the command **on the
router**, over SSH.

```
mjolnir-meshd publish  →  POST /v0/publish  (127.0.0.1:5380)
                               ↓
                      ServiceBookV2 CRDT (crates/mjolnir-mesh/src/crdt/service.rs)
                               ↓
                            gossip (fleet-wide)
                               ↓
          ServiceTable DNS projection (dns_responder.rs) → <name>.mesh
                               ↓
            services[] in every node's directory.json (GET /api/directory)
```

`<name>.mesh` then resolves on **every** node in the mesh (any router
answers the query), and the entry shows up in `hello.mesh`'s Services panel
on every AP without further action — that panel just renders
`directory.json`'s `services[]`.

**FR29 — the IP is pinned, not chosen.** A plain `mjolnir-meshd publish <name>
--port N` always publishes with `ip` = the *publishing node's own* LAN gateway
address (its `10.42.<x>.1`), never an arbitrary host. So: **run the publish
on the router whose LAN your app host is attached to**, unless your app runs
on the router's own gateway IP. For a stationary device elsewhere on that
router's `/24` (a NAS, a Pi, a printer), use `--ip` instead — see below.

### Copy-pasteable example: publish `keyed` on port 3000

SSH to the router over its overlay address (find it from your fleet
inventory or `service mjolnir-meshd diag`):

```bash
ssh root@10.254.<node-id-hash>   # overlay address, not the LAN gateway
```

If `keyed`'s app process is reachable at *this router's own* client gateway
(e.g. it's proxied through the router, or the router itself hosts it):

```bash
mjolnir-meshd publish keyed --port 3000
# published keyed.mesh  ip=10.42.7.1 port=3000
```

If `keyed` instead runs on a stationary box at a known IP on this router's
LAN (the common case — a NAS, a mini-PC, a Pi running the app), publish it
as a device instead so the entry carries that box's real IP, scoped under
this node so it can never collide with another node's device names:

```bash
mjolnir-meshd publish keyed --ip 10.42.7.42 --port 3000 --mac aa:bb:cc:dd:ee:ff
# published keyed.<node>.mesh  ip=10.42.7.42 port=3000
```

Note the printed name for a `--ip` publish: it is scoped to
`<name>.<node>.mesh`, not bare `<name>.mesh` — that's the actual name to
give out. Add TXT metadata with repeatable `--txt`:

```bash
mjolnir-meshd publish keyed --port 3000 --txt proto=http --app --app-path /app
```

`--app` sets TXT `app=v1`. `--app-path` sets `path` and is rejected unless
`--app` is also set. Omit `--app-path` (or pass `/`) and the directory lists
`app=v1` with no `path` key. Without `--app`, TXT stays opaque:
`--txt path=print` still publishes and is not a mini-app. `--txt app=v1` is
the same marker; anything other than the bytes `v1`, or a `path` that fails
the shared rules, is `400` and does not change the service record.

`--txt proto=http` (or `https`) is what makes hello.mesh render the entry as
a clickable link: the CLI stores the record's protocol as `_tcp`, and the
directory projection (`directory_protocol` in `mjolnir-meshd.rs`) promotes a
`proto=http|https` TXT value to the listed protocol. Without it the entry
lists as a bare address.

To release:

```bash
mjolnir-meshd unpublish keyed          # flat/node-hosted publish
mjolnir-meshd unpublish keyed --device # --ip device publish (re-derives the scoped key)
```

Reserved names (`hello`, `id`) are rejected. A name already owned by another
node's key comes back as a 409 with the winning owner — publish is
first-writer-wins with last-writer-wins refresh on the current owner, not a
free-for-all.

### meshctl

`meshctl` is SSH-only today (the control API is deliberately
`127.0.0.1`-bound — `CONTROL_API_PORT` in `mjolnir-meshd.rs` — and no operator
wrapper endpoint exists yet). Until one lands,
`ssh <router> mjolnir-meshd publish ...` as above is the supported operator
path.

## Lane 2 — self-serve, key-owned leased names (router side built)

For an app that holds its own name — no SSH, no operator — the mesh has a
second lane: a name owned by an Ed25519 key instead of by a node. The router
side is built and in use: `walkie-talkie.mesh` publishes this way, signing
claims server-side in its republish loop. What's still pending is a reusable
reference client library, including a browser-held key (bead `8tk`).

```
POST /api/name-claim (hello.mesh, any node's LAN gateway)
        ↓ (signature verified at ingest, spooled)
crates/mjolnir-hello/src/routes.rs  submit_name_claim
        ↓
spool_dir/names/<pubkey>.json
        ↓
meshd's name-claim sweep (bead 71x, ~5s cadence)
        ↓
LeasedNameTable DNS projection (dns_responder.rs) → <name>.mesh
```

A leased name resolves only while its owner keeps renewing (fade window
`LEASED_NAME_RESOLVE_STALE_MS` = 90s; the underlying ownership lease is 1h —
losing connectivity briefly doesn't lose the name, going dark for good does).
One name per key. A different key can only take over an **expired** lease,
never an actively-held one.

**Trust today:** only the router that ingests a claim verifies its signature.
The signature is carried on the gossiped record so every node *can*
re-verify it, but re-verification on gossip apply isn't built yet
(`crates/mjolnir-mesh/src/crdt/leased_name.rs`, "Trust"). Treat key-owned
names as convenient, not as proof of identity.

### Ceremony (implement this in your client)

1. `GET /api/challenge` on any node's `hello.mesh` (LAN gateway,
   `10.42.<x>.1:80`) → `{"challenge":"<hex nonce>"}` (single-use, valid 5 min).
2. Sign the domain-separated preimage with your Ed25519 key
   (`name_claim_signing_message` in `crates/mjolnir-hello/src/routes.rs`):

   ```
   "mjolnir-name-claim:v1\n<challenge_hex>\n<name>\n<port>"
   ```

   `<name>` must be **pre-normalized**: a single lowercase DNS label
   (`mjolnir_mesh::normalize_device_host`), not reserved (`hello`, `id`).
   The server verifies byte-for-byte against what you signed — normalizing
   server-side would invalidate the signature. `<port>` is `0` if you're
   publishing an A-only record.
3. `POST /api/name-claim`:

   ```json
   {
     "pubkey": "<64-hex Ed25519 pubkey>",
     "sig": "<128-hex Ed25519 signature>",
     "challenge": "<hex nonce from step 1>",
     "name": "keyed",
     "port": 3000,
     "ip": "10.42.7.42",
     "scheme": "https",
     "app": { "v": 1, "path": "/entry" }
   }
   ```

   `ip`, `scheme`, and `app` are optional and **not** covered by the signature
   (self-reported, node-vouched only). The preimage stays
   `mjolnir-name-claim:v1\n<challenge>\n<name>\n<port>`, so the same signature
   verifies with or without `app`. Omit `ip` and meshd falls back to your
   request's source address. Set `scheme` to `http` or `https` so hello.mesh
   lists the name as a clickable link; without it the name lists as a bare
   address. `app` is the mini-app marker: `{"v":1}` (no `path`) means `/` and
   projects as TXT `app=v1` with no `path` key. Omit `app` for a plain service.
   A renewal without `app` clears TXT `app` and `path`. An invalid marker is
   `400` and nothing is spooled, so the existing lease is unchanged. The
   challenge is single-use; get a fresh one per claim and per renewal.
4. **Renewal is on you**: re-run the ceremony (fresh challenge, fresh
   signature) well inside the 90s fade window. The `walkie-talkie` app's
   republish loop (`src/lib/server/mesh.ts` in that app) is a working
   server-side example.

## Dialing another iroh endpoint on the mesh

A client iroh endpoint publishes its own UDP socket. This is not a `.mesh`
name and not a service-directory row. The record is keyed by the endpoint id,
which is the lowercase hex of the Ed25519 public key the app uses as its
`iroh::SecretKey`.

The signed bytes are exactly:

```
mjolnir-iroh-dial:v1\n<challenge_hex>\n<port>\n<ip>\n<signed_at_ms>
```

`<ip>` is the client's `10.42` address, dotted decimal. It must be the TCP
address hello sees for the POST. `<port>` is the iroh UDP port, never `0`.
`<signed_at_ms>` is the client's unix time in milliseconds, within two minutes
of the router. There is no relay field. An unknown JSON field is a `400`.

```
GET  http://<lan-gateway>/api/challenge
POST http://<lan-gateway>/api/iroh-dial
GET  http://<lan-gateway>/api/iroh/<endpoint-id>
```

The POST body is `pubkey`, `sig`, `challenge`, `port`, `ip`, `signed_at_ms`.
The GET returns one record (`ip`, `port`, `signed_at_ms`, `sig`, `challenge`)
or `404`. It does not list the book. Renew well inside 90 seconds. A quiet
endpoint drops out of lookup.

Build the app endpoint with `RelayMode::custom` of
`https://edge.worldtree.network` (QUIC address discovery on UDP 7842). Dial
the endpoint id with the signed socket and no relay URL. iroh tries the
socket first. The handshake still checks the endpoint key. On a client SSID
with no internet the relay cannot be reached, and the signed socket is the
only path.

This endpoint only authenticates the request; it never holds your key.
Losing the key means the name fades and frees up after the lease lapses —
no permanent lock, no support ticket required.

## Consuming the directory (from your app or its landing page)

`GET /api/directory` on **any** node's LAN gateway (`10.42.<x>.1:80`)
returns the fleet-wide snapshot: `node`, `neighbors`, `identities[]`,
`services[]`. Every `GET /api/*` on `hello.mesh` sends
`Access-Control-Allow-Origin: *` (`crates/mjolnir-hello/src/routes.rs`, the
`cors` flag on GET routes), so a page on one node's `hello.mesh` can
cross-origin-poll another node's directory to render mesh-wide topology.

- `identities[]` entries carry `last_seen_unix` (ms epoch of the identity's
  last CRDT write) — use it for a recency indicator, not a strict presence
  signal yet (push/liveness wiring is tracked in bead `9vb`/`bux`).
- `services[]` entries carry `name`, `ip`, `port`, `protocol`, and optional
  `txt`/`host_mac` — everything you published in Lane 1 or 2 comes back here.
- No push transport exists yet (bead `9vb`) — poll on a ~5s cadence, matching
  `hello.mesh`'s own frontend.

## Walk-up discovery

Once published (either lane), `keyed.mesh` resolves from any mesh AP — a
phone that joins any node's wifi and asks for `keyed.mesh` gets an answer,
same as `hello.mesh` itself. It also appears automatically in
`hello.mesh`'s Services panel (which renders `directory.json`'s
`services[]`) on every node, with no separate registration step — publish
is the only action required for both DNS resolution and UI discoverability.

## Mini-apps (coming soon)

> **Status: coming soon — not usable on the mesh yet.**
> - The shared contract module (`hello-mesh-web/src/lib/miniapp/contract.ts`)
>   and the router-side manifest fetcher behind `GET /api/apps`
>   (`crates/mjolnir-hello/src/apps.rs`) are merged (commit `503cd17`).
> - The Apps shelf UI that would render them is **not built and not
>   deployed** (`add-app-shelf`, bead `ncy.3`), and no deployed build has been
>   checked to include `/api/apps`. Today every service, app-marked or not,
>   shows as a plain Services entry.
>
> Design: [`openspec/changes/add-mini-app-contract`](../../openspec/changes/add-mini-app-contract/)
> (accepted). User-facing summary:
> [`docs-web/content/join/publish/02-mini-apps.md`](../../docs-web/content/join/publish/02-mini-apps.md).
> Epic: `mjolnir-mesh-ncy`.

A mini-app is a published service that hello.mesh can show as an app card.
The contract:

- **Marker.** TXT `app=v1`, and `path` only when it is not `/`. Operator:
  `mjolnir-meshd publish keyed --port 3000 --txt proto=http --app --app-path /app`.
  `--app-path` requires `--app`. Without `app`, `path` is ordinary TXT
  (`--txt path=print` still publishes). A key-owned claim carries the same
  marker outside the signed preimage: `"app":{"v":1,"path":"/app"}`.
  `{"app":{"v":1}}` means path `/`. Invalid markers are rejected before
  publish (`400`). Consumers still re-validate.
- **Manifest.** The app serves `/.well-known/mesh-app.json`:

  ```json
  {"v":1,"name":"Keyed","description":"Tasks for the house","icon":"/icon.png","embed":"card","height":480}
  ```

  **Routers fetch it, not browsers.** Each node's `mjolnir-hello` refreshes
  manifests and icons in the background (only the record's own `ip` inside
  `10.42.0.0/16` or `10.254.0.0/16`, no redirects, 3 s timeout, 128 KiB cap,
  5 min refresh, last-good kept 1 h) and serves the results from memory at
  `GET /api/apps`. A visitor's browser never contacts an app host before the
  visitor opens the app, and apps need no CORS. A missing or invalid manifest
  degrades to a link tile. Manifest values are rendered as text or image
  sources, never as HTML.
- **Insertion.** `embed: card` becomes a tap-to-load, sandboxed iframe on the
  app's own origin, with an open-in-new-tab control. Everything else is a
  link. Cards are allowed **only for apps on a non-reserved `.mesh` name
  host**: IP-literal hosts (including every node's gateway address), the
  reserved names `hello`/`id`, and the current page origin always link out,
  because app script must never run in an origin that can hold a visitor's
  hello.mesh key.
- **Bridge.** A versioned `postMessage` envelope `{"mesh":"mini-app/v1",...}`
  with origin-pinned send and receive. v1 types: app→host `ready`,
  `resize {height}` (clamped 120–640 px), `open {url}`; host→app `init`.
  Identity over the bridge is a separate accepted design, not built:
  [identity-assertion.md, "Planned: embedded transport"](../network-coordination/identity-assertion.md#8-planned-embedded-transport-not-built).

What you can do today: publish with `--app` (or `--txt app=v1`) and serve a valid
manifest. Nothing displays it yet, but both are already valid under the
contract. To sign visitors in now, use the full-page `/assert` redirect.

## Identity

For the person-level identity ceremony that name-claims build on (nonce
issuance, signing, spooling — same shape, different preimage), and the
`/assert` handoff model, see
[`identity-assertion.md`](../network-coordination/identity-assertion.md)
and [`user-identity.md`](../network-coordination/user-identity.md).
