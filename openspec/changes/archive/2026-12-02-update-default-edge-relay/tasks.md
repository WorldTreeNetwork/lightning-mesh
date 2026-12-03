# Tasks

- [x] Empty relay list selects `https://edge.worldtree.network`, never `RelayMode::Staging` or `RelayMode::Default`.
- [x] Computed LAN mode uses that relay and does not dial per-peer tunnels.
- [x] `--no-relay` and `--lan` stay `RelayMode::Disabled`. Explicit `--relay` still wins and still selects internet mode.
- [x] Init script does not pass `--relay` for the default.
- [x] `mjolnir-node` uses the same empty-list default.
- [x] Docs that named n0 staging as the default name Edge.

## Out of scope

- Rolling the binary onto the house.
