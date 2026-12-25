# Project Instructions for AI Agents

This file provides instructions and context for AI coding agents working on this project.

<!-- BEGIN BEADS INTEGRATION v:1 profile:minimal hash:ca08a54f -->
## Beads Issue Tracker

This project uses **bd (beads)** for issue tracking. Run `bd prime` to see full workflow context and commands.

### Quick Reference

```bash
bd ready              # Find available work
bd show <id>          # View issue details
bd update <id> --claim  # Claim work
bd close <id>         # Complete work
```

### Rules

- Use `bd` for ALL task tracking — do NOT use TodoWrite, TaskCreate, or markdown TODO lists
- Run `bd prime` for detailed command reference and session close protocol
- Use `bd remember` for persistent knowledge — do NOT use MEMORY.md files

## Session Completion

**When ending a work session**, you MUST complete ALL steps below. Work is NOT complete until `git push` succeeds.

**MANDATORY WORKFLOW:**

1. **File issues for remaining work** - Create issues for anything that needs follow-up
2. **Run quality gates** (if code changed) - Tests, linters, builds
3. **Update issue status** - Close finished work, update in-progress items
4. **PUSH TO REMOTE** - This is MANDATORY:
   ```bash
   git pull --rebase
   git push
   git status  # MUST show "up to date with origin"
   bd dolt pull && bd dolt push   # Dolt is the beads source of truth (refs/dolt/data)
   ```
   (JSONL `.beads/issues.jsonl` is an export for viewers. Cross-machine beads
   sync is `bd dolt pull` / `bd dolt push` against git+ssh origin.)
5. **Clean up** - Clear stashes, prune remote branches
6. **Verify** - All changes committed AND pushed
7. **Hand off** - Provide context for next session

**CRITICAL RULES:**
- Work is NOT complete until `git push` succeeds
- NEVER stop before pushing - that leaves work stranded locally
- NEVER say "ready to push when you are" - YOU must push
- If push fails, resolve and retry until it succeeds
<!-- END BEADS INTEGRATION -->


## Build & Test

```bash
cargo build --workspace          # Cargo workspace (crates/*)
cargo test --workspace
cargo clippy
deploy/openwrt/build.sh          # cross-build static aarch64 mjolnir-meshd for routers
crates/mjolnir-acme/pebble/run.sh  # HTTPS issuance end to end against a local
                                 # Pebble (test ACME server); needs Go. Never
                                 # touches a public CA. See crates/mjolnir-acme/README.md
# Lightning Admin is the native desktop editor (not hello.mesh):
#   cd admin && bun install && bun run tauri dev
# Discovery, fleet network name, and guild verbs (keyspace.* ops).
# Admin + workplace guild ceremony: .grok/skills/guild-ceremony
#   (lightning-guild, order in admin/scripts/guild/ceremony.rhai).
# Windows MSI/NSIS: boot morphist-win11, then
#   admin/scripts/windows-build/release.sh
# (see AGENTS.md + admin/scripts/windows-build/README.md)
```

On this host `target/` is often **root-owned** — `cargo test --workspace`
fails with permission denied. Use `CARGO_TARGET_DIR=/tmp/lm-target` rather
than `sudo cargo`. `admin/` is not a workspace member; its crate uses
`admin/src-tauri/target`.

## Deploy (hello.mesh / fleet)

```bash
deploy/openwrt/build-hello.sh    # web build → embed → cross-build (ORDER MATTERS:
                                 # rust-embed bakes crates/mjolnir-hello/static/ into
                                 # the binary; stale static/ = stale UI shipped)
deploy/openwrt/update-fleet.sh   # sequential health-gated rollout over the
                                 # selected installation (fleet-file.sh;
                                 # default fleet-nodes.conf)
                                 # (leaf-first, wired jump node last; halts on failure;
                                 # unchanged binaries are not restarted)
deploy/openwrt/join-wifi.sh root@<node> 'SSID'  # one node joins an existing Wi-Fi
                                 # and feeds the mesh; restores itself on failure
                                 # (README "Internet from an existing Wi-Fi")
```

Facts that have bitten before:
- `mjolnir-hello` binds each node's **LAN address** (`10.42.<x>.1:80`), NOT the
  overlay `10.254.x` — post-deploy HTTP checks (`/api/health`, `/api/radio`)
  must hit LAN gateways, which are routed mesh-wide. SSH stays on overlay addrs.
- The web TopologyPanel fetches neighbors' `/api/radio` at their subnet-derived
  LAN gateway (CORS is enabled on GET `/api/*` for this).
- Don't deploy from a dirty tree in `hello-mesh-web/` or `crates/`.
- Live Let's Encrypt issuance for `worldtree.network` (Cloudflare DNS-01) already
  runs in the Mjolnir gateway: `WorldTreeNetwork/mjolnir`,
  `native/mjolnir_gateway/src/{acme,cloudflare}.rs`. Mesh HTTPS issuance leans
  on it as the DNS adapter. Details: `bd memories mjolnir-gateway`.
- Mesh work from the agent laptop when the client SSID has no internet:
  `deploy/openwrt/mesh-errand.sh` (`/mesh-errand`). Set `ERRAND` for on-box
  work; always restores the working Wi-Fi.

## Architecture Overview

A decentralized router mesh: symmetric, non-authoritative nodes; **the L3
overlay (iroh + babeld + CRDT) is the product, the radio is plumbing**.

- `crates/mjolnir-mesh` — `mjolnir-meshd`, the OpenWrt router daemon:
  802.11s backhaul (`br-mesh`), derived `10.254.<blake3(node_id)>/16`
  overlay addressing, babel routing, single overlay TUN `mjolnir0` for
  cross-site iroh traffic (bead `buw`).
- `crates/mjolnir-meshctl` — `meshctl`, operator-side RouterOS reconciler.
- Voice/media (the desktop `mjolnir-node` daemon plus `mjolnir-audio`,
  `mjolnir-media`, `mjolnir-moq`) was extracted to the separate `mjolnir-voice`
  repository; this repo is the router mesh only.
- `deploy/openwrt/` — fleet install/update: staged payload + detached apply
  with health-gated rollback (in-band safe; ethernet at `192.168.1.1` is
  recovery of last resort). See `docs/deploy/node-operations.md`.
- Design docs live in `docs/network-coordination/` and `docs/vision/`;
  decisions are tracked in beads (`bd show <id>`).

## Conventions & Patterns

- The management plane is the overlay: reach nodes at their derived
  `10.254.x` address over SSH; keep a maintainer inventory of node ids.
- No mDNS for mesh-wide/management discovery — gossip/CRDT address book
  (`buw.9`/`0yb`) is the direction; mDNS is link-local bootstrap only.
- Never bridge client L2 segments across nodes (breaks broadcast
  containment); each node owns its routed `/24`.
- Disruptive node changes go through `mjolnir-apply` (snapshot → apply →
  health gate → rollback), never through a live SSH session doing the
  mutation inline.
- Guest-client roam (`sz9`): `crates/mjolnir-mesh/src/roam.rs` + meshd
  `roam_loop` — `proxy_arp` on the client bridge plus host `/32`s (proto 158)
  for phones that kept another node's IP. Do not drop `pub mod roam`. Field
  validation is `0pv`.

## Intention

Work loop: intend → steer → change → advise → act → fold.
Tracker is beads (`bd`; DAG nodes are `--type node`). Living specs are
`openspec/specs/`; in-flight work is `openspec/changes/`. Read
[`openspec/AGENTS.md`](openspec/AGENTS.md) before changing behavior.
