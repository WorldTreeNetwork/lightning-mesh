# mjolnir-acme

The network half of HTTPS certificate issuance (openspec change
`add-https-aliases`, bead `mjolnir-mesh-b6j.1`). `mjolnir-mesh` holds the
socket-free seams and the owner-authorization rules; this crate implements
them against a real issuer and a real DNS provider, using the HTTP and TLS
stack `mjolnir-hello` already links.

| Module | What it does |
|---|---|
| `directory` | RFC 8555 over HTTPS: `DirectoryTransport` for any issuer |
| `jws` | ACME account key (ES256) and external account binding |
| `cert` | Host-local TLS key, CSR, certificate field parsing |
| `install` | Verified, atomic replacement of the listener's key and chain |
| `renew` | Renewal policy: aggressive, inside issuer limits |
| `node` | One machine from no certificate to an installed, renewed one |
| `cloudflare` | DNS-01 TXT writer for zones hosted on Cloudflare |
| `challtestsrv` | TXT writer for a local Pebble test run |

## Scope

`node` covers a machine that is the serving host, the gateway and the DNS
gate at once. A host that reaches the issuer through another node, and a DNS
adapter operated by someone else, are not built: see `design.md` in the
change, section "Live issuance".

## Configuration

`mjolnir-hello --https-config <file>` runs the renewal loop inside the front
desk; add `--https-once` for a single pass. The file is JSON. It names files
that hold secrets and holds none itself.

```json
{
  "fqdn": "<the HTTPS name, exactly as served>",
  "zone": "<DNS zone the challenge is published under>",
  "directory_url": "<issuer ACME directory URL; no default>",
  "owner_key_file": "<hex Ed25519 seed of the key that owns the name>",
  "dns": { "provider": "cloudflare", "zone_id": "<id>", "token_file": "<path>" }
}
```

Optional keys, with defaults: `account_key_file`
(`/etc/mjolnir/https/acme-account.p8`), `tls_cert` (`/etc/mjolnir/hello.crt`),
`tls_key` (`/etc/mjolnir/hello.key`), `state_file`
(`/etc/mjolnir/https/state.json`), `status_file`
(`/var/run/mjolnir/https-names.json`), `contacts`,
`external_account_binding` (`key_id`, `hmac_key_file`), `extra_roots_file`.

`fqdn` is `<key-label>.<mesh-label>.<zone>`. The key label must be a label of
the key in `owner_key_file` (for a router's front desk, its node label:
`mjolnir_mesh::https_label(HttpsLabelKind::Node, ..)`), or signing the
authorization fails. The mesh label is `mjolnir_mesh::house_mesh_label` of the
house guild id. Nothing composes the name for you yet.

The Cloudflare token needs only "Zone / DNS / Edit" on the one zone.

## Testing

```bash
CARGO_TARGET_DIR=/tmp/lm-target cargo test -p mjolnir-acme   # offline: mock issuer, mock Cloudflare
crates/mjolnir-acme/pebble/run.sh                            # a real ACME server, on loopback
```

`pebble/run.sh` installs Pebble (Let's Encrypt's test ACME server) at a pinned
release with `go install`, starts it with its challenge test server, and runs
the ignored tests: issue and renew through the transport, one node from no
certificate to installed and renewed, and that certificate served by
`mjolnir-hello` to a strict TLS client. It contacts no public CA and no DNS
provider.
