# update-default-edge-relay

> **ACTIVE BUILD**

**Rigor:** brief. Activated in chat: "let's make it default to use edge.worldtree.network".

## Why

The house daemon computed LAN mode as `--no-relay`, so outdoor, OpenWrt One, and tr3000 never dialed a relay. Internet mode with an empty list used n0 staging. WorldTree Edge (`https://edge.worldtree.network`) is the public relay on mjolnir `origin/main` `64257d3a`.

## What

Empty relay lists use `RelayMode::custom` of that URL. Computed LAN mode keeps the shared-L2 data plane and still uses Edge. `--no-relay` and the `--lan` flag stay off. `--relay` still overrides and still selects internet mode. The init script does not pass `--relay`.

## Impact

- Capabilities: ADDED `edge-relay`
- `ARCHITECTURE.md` does not change shape. The relay is still one iroh endpoint option.

## User journey & surfaces

No new UI because the surface is the daemon default and the existing UCI `mode` / `relay` keys. Operators see Edge in the endpoint address when the relay list is empty, and relays off when they set `--no-relay` or `--lan`.

## Out of scope

- Fleet rollout of the new `mjolnir-meshd` binary.
- `RelayMode::Default`, n0 staging, and Mjolnir's 3-second n0 failover.
- Copying the indexer `clear_address_lookup()` onto meshd. House discovery stays mDNS.
- The iroh 1.0.0 spike pin and the workspace `<1.6` pin.
