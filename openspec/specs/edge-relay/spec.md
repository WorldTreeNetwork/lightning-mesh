# edge-relay

The iroh relay Lightning Mesh uses when the operator does not name one.

## ADDED Requirements

### Requirement: WorldTree Edge is the default relay

When relays are enabled and no relay URL is configured, `mjolnir-meshd` and
`mjolnir-node` SHALL select `RelayMode::custom` containing only
`https://edge.worldtree.network`. A URL-only relay URL enables QUIC address
discovery on UDP 7842. The daemons SHALL NOT select `RelayMode::Default` or
`RelayMode::Staging`. An explicit relay URL list SHALL replace that default.
`--no-relay` SHALL select `RelayMode::Disabled`. The `--lan` flag SHALL imply
`--no-relay`.

The house `mesh` command with neither `--internet`, `--lan`, nor `--relay`
SHALL stay in LAN mode: shared-L2 babel, no per-peer data tunnels, mDNS, and
the identity ULA bind. That command SHALL still use the Edge relay. The
OpenWrt init script SHALL NOT pass `--relay` to obtain this default, because
a relay argument selects internet mode.

#### Scenario: House default

- GIVEN `mjolnir-meshd mesh` with no `--internet`, no `--lan`, and no `--relay`
- WHEN the endpoint relay mode is chosen
- THEN the relay map is exactly `https://edge.worldtree.network`
- AND per-peer tunnels stay off

#### Scenario: Offline opt-out

- GIVEN `--no-relay`, or the `--lan` flag
- WHEN the endpoint relay mode is chosen
- THEN the relay mode is `RelayMode::Disabled`

#### Scenario: Operator override

- GIVEN one or more `--relay` URLs
- WHEN the endpoint relay mode is chosen
- THEN those URLs are the relay map
- AND internet mode is selected
