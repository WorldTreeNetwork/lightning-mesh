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
that hold secrets and holds none itself, and it does not hold the name.

```json
{
  "directory_url": "<issuer ACME directory URL; no default>",
  "dns": { "provider": "cloudflare", "zone_id": "<id>", "token_file": "<path>" }
}
```

Optional keys, with defaults: `account_key_file`
(`/etc/mjolnir/https/acme-account.p8`), `tls_cert` (`/etc/mjolnir/hello.crt`),
`tls_key` (`/etc/mjolnir/hello.key`), `state_file`
(`/etc/mjolnir/https/state.json`), `status_file`
(`/var/run/mjolnir/https-names.json`), `contacts`,
`external_account_binding` (`key_id`, `hmac_key_file`), `extra_roots_file`.

The name is derived on every pass by
`mjolnir_mesh::https_front_desk::FrontDesk`, the same value the TLS listener
uses: `<node key label>.<mesh label>.<zone>` from the node identity seed
(`mjolnir-hello --node-secret`, default `/etc/mjolnir/secret`, meshd's
`secret_file`), the guild (`--house-guild-file`, default
`/etc/mjolnir/house-guild-id`) and the zone (`--https-zone`, UCI
`mjolnir.https.zone`, default `mesh.worldtree.network`). The seed that derives
the name is the key that signs its issuance authorization. A node with no
guild has no name: the pass returns `NoName` and contacts nobody. A guild that
appears or changes is picked up on the next pass; the old name's status record
is removed and a certificate for the new name is requested.

`fqdn` is accepted only as a check: if present it must equal the derived name,
or the pass returns `NameRefused` and issues nothing. `zone` and
`owner_key_file` are no longer keys of this file and are refused.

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
