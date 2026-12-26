# OpenWrt mt76 node deploy — mjolnir-mesh

For the open WiFi-6 mesh nodes (OpenWrt on mt76 hardware: MT7981 / MT7986,
aarch64). Unlike the MikroTik target there is **no container** — OpenWrt is real
Linux, so the overlay runs as a native static binary supervised by procd,
alongside babeld. See `mjolnir-mesh-0xu` / `mjolnir-mesh-w1l` (Cudy MT7981 fleet)
and `docs/network-coordination/radio-backhaul-and-discovery.md`.

## Build

```sh
deploy/openwrt/build.sh            # -> deploy/openwrt/mjolnir-meshd-aarch64
```

Static `aarch64-unknown-linux-musl` binary (no shared-lib deps), cross-built in
the `messense/rust-musl-cross:aarch64-musl` container (the repo is mounted, so
`target/` is reused and rebuilds are incremental). The artifact is git-ignored —
rebuild as needed. The startup banner stamps the git short-SHA (`MJOLNIR_BUILD`,
`-dirty` if the tree is dirty); see "Verify identity" below.

### Build the hello.mesh front desk (optional, S7 / mjolnir-mesh-eei)

```sh
deploy/openwrt/build-hello.sh       # -> deploy/openwrt/mjolnir-hello-aarch64
```

`mjolnir-hello` is an entirely optional peripheral service — a node runs the
mesh fine without it. If `deploy/openwrt/mjolnir-hello-aarch64` is missing,
`install-node.sh` prints a warning and does not stage it. **Ordering dependency:** the SvelteKit frontend
must be built and synced into `crates/mjolnir-hello/static/` *before* the Rust
cross-build, because `rust-embed` bakes the contents of that directory into
the binary at compile time (`crates/mjolnir-hello/src/assets.rs`).
`build-hello.sh` does both steps in order (`cd hello-mesh-web && bun run
build:embed`, then the same cross-build approach as `build.sh`); set
`SKIP_WEB=1` to reuse an already-fresh `static/` and skip the `bun` step.

## Install on a node

One command — idempotent, safe to re-run, and safe to run **in-band** (over the
802.11s mesh or the very wifi being reconfigured — mjolnir-mesh-6e5):

A box that is still stock OpenWrt (first SSH at `root@192.168.1.1` after the
Cudy intermediate and the official sysupgrade) goes through
`deploy/openwrt/provision/provision-node.sh`. That is the command Lightning
Admin runs. It preflights the binary and the offline package cache, calls
`install-node.sh --wireless`, follows the client gateway meshd claims, appends
that address to the inventory, renders peers for this node only, and prints a
lamp reading. `--check` is read-only. A missing `/etc/mjolnir/house-guild-id`
is a healthy first node: the lamp and the backhaul socket follow the identity
ULA, and UDP 49737 is the pass/fail for that socket. `10.254` is not assigned.
`creat(/etc/mjolnir/babeld.underlay.pid): File exists` in logread is babeld
restarting, not a failed apply. The script does not SSH the other routers.

Once meshd stays up it claims `10.42.x.1/24` on `br-lan` and deletes stock
`192.168.1.1`. Later SSH to the stock address times out. The inventory column
is the live gateway (`tr3000-b` is `10.42.149.1`). A node that still serves
`192.168.1.1` as its client LAN (the bench WR3000S) keeps that address.
`--bind-iface` pins SSH to the cable NIC when it is not the default route.
The script will not renew DHCP on the default-route interface.

```sh
deploy/openwrt/provision/provision-node.sh --name tr3000-b --group bench root@192.168.1.1
deploy/openwrt/provision/provision-node.sh --check root@10.42.149.1
deploy/openwrt/install-node.sh root@<node-ip>                      # binary/deps only
deploy/openwrt/install-node.sh --wireless node.env root@<node-ip>  # + (re)run setup-wireless.sh
```

It works in two phases. **Stage** (non-disruptive): pushes the binary, init
scripts, `setup-wireless.sh`, and the applier to `/root/mjolnir-stage`, and
prefetches the packages (`babeld`, `kmod-tun`, `kmod-nft-socket`, both `wpad` variants) as local
files — via the node's feeds when it has internet, else from the local
`deploy/openwrt/pkg-cache/` (auto-filled from any node that *can* fetch; a
fresh box with no WAN installs entirely from the cache). Each run prunes that
cache: opkg `*.ipk` files go, kernel and `kmod-*` files keep only the newest
kernel release in the cache, and every other package keeps its newest
version. `hostapd-common`, `wpad-basic` and `wpad-mesh` are kept as one set of
the same revision, because each `wpad` pins its exact `hostapd-common`
(`pkg-set.sh`). **Apply** (detached):
`mjolnir-apply` runs on the node under `setsid`, so the SSH session dying
mid-wifi-bounce doesn't matter. It snapshots configs/binary/wpad, applies
idempotently (the `wpad-basic`→`wpad-mesh` swap is **skipped once done** — 
re-runs never bounce wifi). The swap hands `hostapd-common` at the exact
revision `wpad-mesh` pins, in the same offline `apk add`, because a stock
25.12.5 image ships an older `hostapd-common` and apk will not upgrade a
package it is not given. It also starts `wpad` before `wifi reload` if the
swap stopped the daemon: wifi-scripts waits on the `wpa_supplicant` ubus
object and leaves the radios down when that process is absent. Then it health-gates: if the apply touched wifi or
restarted a live meshd, a mesh peer or a pre-apply `10.254.x` neighbour must
answer within `--health-timeout` (default 120 s) or **everything rolls back**
(configs, previous binary, previous wpad from the prefetched package) and wifi
comes back up on the old config. `install-node.sh` polls
`/root/mjolnir-stage/result` over reconnecting SSH and reports
`OK` / `ROLLED_BACK` / `FAILED` with the log tail. `--stage-only` stages
without applying.

On a **fresh** node it also drops the UCI config template; on an existing node
it leaves the rest of `/etc/config/mjolnir` untouched. After a successful
apply it rewrites `list peer` from the selected fleet inventory (every other
member's node id) and starts `mjolnir-meshd`, so the running process is using
that list. A router that is not in the inventory yet is not peered by anyone
else: add its member line, then `update-fleet.sh`. Fresh nodes have no health
baseline (no `10.254.x` neighbours), so the gate is skipped — there is nothing
to regress.

`kmod-nft-socket` is **required**. The Edge relay is on by default and its guard
is an nft `socket cgroupv2` rule. Without the module meshd keeps running and
babel still routes, but the endpoint never opens: no gossip and no gateway. The
applier fails before changing anything if it cannot install it, and the health
gate requires UDP 49737 to reopen when it was open before the apply.

`kmod-tun` is **required** whenever per-peer iroh tunnels run (`lan_tunnels=1` or
`mode internet`): without it `/dev/net/tun` is absent and a tunnel fails to come
up with `No such file or directory (os error 2)`.

What lands on the node:

| path | role |
|------|------|
| `/usr/bin/mjolnir-meshd`          | the static daemon |
| `/etc/init.d/mjolnir-meshd`       | procd service (START=95) |
| `/etc/init.d/mjolnir-babeld`      | procd service for babeld (START=96) |
| `/etc/config/mjolnir`             | UCI config (peers, backhaul_iface, mode, …) |
| `/root/setup-wireless.sh`         | 802.11s backhaul + client-AP helper |
| `/usr/sbin/mjolnir-apply`         | detached applier (snapshot → apply → health gate → rollback) |
| `/usr/sbin/mjolnir-dongle`        | plug-and-play USB wifi (supported-hardware table + auto-config) |
| `/etc/hotplug.d/usb/70-mjolnir-dongle` | configures a supported dongle the moment it's plugged in |
| `/root/mjolnir-stage/`            | staged payload, prefetched packages, apply log + result |
| `/usr/bin/mjolnir-hello`          | the front desk binary — OPTIONAL, only staged if built locally |
| `/etc/init.d/mjolnir-hello`       | procd service for the front desk (START=97, always staged; runs when the binary is present and `hello.enabled` is `'1'`) |

### hello.mesh front desk (optional, S7 / mjolnir-mesh-eei)

`mjolnir-hello` serves the static frontend + read-only mesh API at the node's
**LAN gateway IP** (and, via the `.mesh` responder, at `hello.mesh`). It is
optional: a node runs the mesh with or without it. **Staging the binary is the
opt-in** — the UCI template ships `option enabled '1'`, and `mjolnir-apply`
adds an enabled `hello` section to an already-provisioned node that lacks one
whenever `/usr/bin/mjolnir-hello` is present. A node without the binary stays
mesh-only.

1. Build it: `deploy/openwrt/build-hello.sh` (see above) — its absence just
   means `install-node.sh` skips staging the binary; the init script and UCI
   template still land so a node is ready the moment a binary shows up.
2. Keep a node mesh-only even with the binary present: set
   `option enabled '0'` in the `hello` section of `/etc/config/mjolnir` (the
   template ships `'1'`; the init script treats a missing value as `'0'`),
   then `service mjolnir-hello stop`. To turn it back on, set `'1'` and re-run
   `install-node.sh` (or `service mjolnir-hello enable && service mjolnir-hello start`).
3. The init script resolves the node's LAN gateway IP itself at start time via
   netifd (`network_get_ipaddr` on the logical interface named by
   `option lan_iface`, default `'lan'`) and binds
   `mjolnir-hello --bind <lan-ip>:<port> --directory-file <path> --spool-dir
   <path>` — the last two default to the exact paths `mjolnir-meshd` uses
   (`/var/run/mjolnir/directory.json`, `/var/run/mjolnir/pending`), which are
   the daemon seams the two processes share.
4. `mjolnir-apply` treats hello as a second, independent lifecycle: it
   installs/enables it only when `enabled 1` is already in the config it just
   applied, restarts it on a changed binary or first opt-in, and afterwards
   probes `http://<lan-ip>:<port>/api/health` for up to ~12s as a **non-fatal**
   reachability check — a hello hiccup is logged as a `NOTES` warning in the
   apply result, never a mesh rollback (only the mesh's own babel/wifi health
   matters for that gate).

Verify: `curl http://<node-lan-ip>/api/health` (or `/` for the frontend) from a
box on that node's LAN.

### USB wifi dongles are plug-and-play (`mjolnir-dongle`)

Plug a **supported** USB wifi dongle into any fleet node and it configures
itself — via hotplug on a running node, and during `setup-wireless.sh` /
`mjolnir-apply` when one is already present. No per-node forethought needed:
drivers for *every* device in the supported-hardware table are preinstalled on
*every* node (and prefetched with dependencies into `pkg-cache/`), so a dongle
works in the field even on a node with no internet.

The table lives at the top of `files/usr/sbin/mjolnir-dongle`
(`vid:pid → kmods → role`) — **adding a validated device there is the whole
procedure**. Supported today:

| device | vid:pid | role |
|--------|---------|------|
| Ralink RT5370 2.4 GHz | `148f:5370` | `ap2g` — dedicated 2.4 GHz client AP |

The `ap2g` role brings the dongle up as a 2.4 GHz client AP bridged into
`br-lan`, mirroring the staged `clientap2g` network name and key (WPA2 for
IoT), on the far end of the band from the mesh backhaul channel. This is the
practical answer to the `oaq` quirk: the internal radio can't safely run
mesh-point + AP concurrently, so the dongle carries the 2.4 GHz clients.
Manual runs/debug: `mjolnir-dongle apply`, `logread -e mjolnir-dongle`.

### babeld is supervised by procd, not meshd (mjolnir-mesh-m8t)

Split of concerns: **meshd renders the config** (`/etc/mjolnir/babeld.conf`) and
**procd owns the process *and* the restarts**. `mjolnir-babeld` declares
`procd_set_param file /etc/mjolnir/babeld.conf`, so procd restarts babeld whenever
meshd rewrites it — meshd starts babeld once and otherwise stays out of the
restart loop. (Driving those restarts synchronously from meshd wedged the daemon
under rapid config churn — `mjolnir-mesh-qz9`.) meshd never `fork()`s babeld
itself; that chain orphaned babelds on `SIGKILL`. `install-node.sh` disables the
stock `babeld` service so the two don't both run. Note babeld 1.13 exits on
`SIGHUP` rather than reloading, so config reloads are clean restarts
(`mjolnir-mesh-2zz` tracks adding procd respawn).

## Fleet rollout

The current installation is `fleet-nodes.conf` (name, fallback SSH address,
node id, model, notes, group; leaf-first order, wired jump node last), unless
`~/.config/lightning-admin/fleet-location` names another stem.
Peers are the other members of the same group (`house`, `bench`, or `away`
for a kept id that is not on this backhaul). Another
installation is a separate file: `LIGHTNING_FLEET_FILE=/path/to.conf`, or
`LIGHTNING_FLEET=<name>` for gitignored `fleet.d/<name>.conf` (template
`fleet.d/installation.conf.example`). `deploy/openwrt/fleet-file.sh` resolves that.
`deploy/openwrt/fleet-scan.sh` asks neighbors and the fallback addresses for
`GET /api/node` and writes that installation's dial file:
`~/.config/lightning-admin/fleet-reach.json`, or `fleet-reach.<name>.json`
when a named installation is selected. Rollout dials that address when the
node id is there. The scan does not edit the working file, and it is not the
guild list.
Lines written `name|-|-|model|notes` are hardware in the installation that
has no node id yet; rollout tools skip them. Roll an update to every
reachable member, one at a time, with:

```sh
deploy/openwrt/update-fleet.sh                       # binary/deps everywhere
deploy/openwrt/update-fleet.sh --wireless node.env   # + radio config everywhere
deploy/openwrt/update-fleet.sh m3000                 # a single named node
```

It halts on the first failure (that node has rolled itself back; re-runs are
idempotent) and skips-and-reports unreachable nodes. After a rollout, sweep the
fleet with `deploy/openwrt/validate-fleet.sh` (read-only: build stamp, effective
backhaul vs inventory, pt9 claim convergence, babel routes).

Reaching `10.254.x` depends on where the workstation sits:

- **On the mesh** (client Wi-Fi or a node's LAN port): `10.254/16` is
  babel-routed directly from the client subnet — **no jump host**. A stale
  `ProxyJump` line actively breaks this; keep the stanza jump-free:

  ```
  Host 10.254.*
      User root
      StrictHostKeyChecking accept-new
  ```

- **On the upstream LAN** (outside the mesh, e.g. the network feeding the
  gateway's WAN): the mesh correctly refuses SSH on WAN, so you need one wired
  node as jump host — add `ProxyJump root@192.168.1.1` to the stanza above.

New box? Stock Cudy only takes a signed image. Cudy-signed intermediates live
in [`vendor-firmware/`](vendor-firmware/) (Git LFS — `git lfs pull` after
clone). Flash the matching board bin from the stock web UI, then official
OpenWrt sysupgrade, then provision over ethernet (`install-node.sh
root@192.168.1.1`, then `--wireless`), get its id (`mjolnir-meshd status`), and
add its line to the installation file (`fleet-nodes.conf` for the current
one). `mjolnir-meshd id` binds the identity ULA on `br-mesh` and does not need a house `/128`. `status` prints the id with no socket. Design rationale:
`docs/deploy/node-operations.md`. Wrong intermediate (indoor vs Outdoor vs
Wall) bricks the box.

AP3000 Outdoor brought up next to the DWeb `m3000` field box: **both client
APs are OPEN** (no SSID password). Factory default in `setup-wireless.sh` is
`CLIENT_ENC=none`, `CLIENT_SSID=⚡` (U+26A1 network name), `COUNTRY=US`.
The live pair still beacons `Lightning Mesh` until an operator
`mjolnir-apply` with `RUN_WIRELESS=1` changes it — radio apply is explicit
and does not write identikey-log or mint guild membership. Associating to
the client SSID is not membership. `mjolnir-mesh` is the 802.11s backhaul
mesh id (beaconed; phones do not join it). Full matched-knobs table,
remaining diffs, and the next-node recipe:
[`NOTES-dweb-ap3000.md`](NOTES-dweb-ap3000.md).

### Internet from an existing Wi-Fi (travel)

One node can join a Wi-Fi network and carry the whole mesh:

```sh
deploy/openwrt/join-wifi.sh --scan root@10.42.61.1
deploy/openwrt/join-wifi.sh root@10.42.61.1 'Network name'          # prompts
deploy/openwrt/join-wifi.sh --saved root@10.42.61.1 'Network name'  # been here before
deploy/openwrt/join-wifi.sh --off root@10.42.61.1
```

The change runs detached and restores the old settings unless the new network
reaches the internet and the mesh stays up. It uses the 2.4 GHz radio
(`radio0`); the 5 GHz radio keeps the backhaul. That node's client AP goes off
unless `--keep-ap`, so clients use the other nodes. A network with a sign-in
page is rolled back.

- WAN ports are for an internet source. LAN ports are for client devices.
- Never cable two nodes LAN to LAN. Every node uses the same gateway MAC, so the
  bridges see their own address come back (`received packet with own address`).
- A node's `10.42.x` can change when it first hears the rest of the mesh and
  another node already owns that `/24`. Trust the node id, not the address.
- A Mac cabled to one node but online through Wi-Fi sends the other nodes'
  addresses to Wi-Fi. The fleet tools find the cable and use it
  (`ssh-cable.sh`; `FLEET_CABLE_IFACE=none` turns that off). For your own
  `ssh`, add `-o BindInterface=<cable>`.

Travelling nodes get their own installation file (`fleet.d/travel.conf`, group
`travel`), used with `LIGHTNING_FLEET=travel`. At home, run the default rollout
so their peer lists go back to the house.

### Secrets

Fleet-wide wireless secrets (`MESH_KEY`, `CLIENT_KEY`, `FT_KEY`, …) live in
`fleet-secrets/wireless.env` — **gitignored**; copy the checked-in
`wireless.env.example` and fill it in, then pass it with
`--wireless fleet-secrets/wireless.env`. The applier wipes the staged copy
from the node after use (the values persist in `/etc/config/wireless`, which
is their job). Secrets that deliberately do NOT live in the repo or this dir:
each node's iroh identity (`/etc/mjolnir/secret`, generated on-node, never
leaves it — a dead node means a new identity + inventory line, by design),
root passwords (set at flash time, keep them in your password manager), and
the workstation SSH key that dropbear trusts (`~/.ssh`).

## Reaching & operating nodes (runbook)

The gotchas that otherwise get re-discovered every time:

**Installs/updates run in-band.** `install-node.sh` stages first and applies
detached with health-gated rollback, so the wifi bounce (wpad swap,
`setup-wireless.sh`) cutting your SSH session is expected and harmless — the
script reconnects and reports the result. On a node that has already claimed
its client `/24`, recovery is that `10.42.x.1` gateway (or link-local on the
cable), because stock `192.168.1.1` has been removed. `192.168.1.1` is only
the first contact on a fresh OpenWrt image, and the lasting client LAN of a
node that has not claimed (the bench WR3000S still answers there).

**Reaching a node — three paths:**
- **Wired / direct** — plug the build machine into the node's LAN port. A fresh
  OpenWrt image answers at `192.168.1.1`. After meshd claims, the same port
  answers at `10.42.x.1`. That survives a wifi bounce. Do not replace the
  laptop's default route to get there; the cable is a second interface.
- **Over the mesh (jump host)** — a node that is only on the 802.11s backhaul
  is reached through a wired peer with SSH `ProxyJump`, at that node's client
  gateway `10.42.x.1` (SSH is allowed because the mesh iface sits in the `lan`
  zone). Current meshd does not assign `10.254`. The node id is the `node id`
  line of `mjolnir-meshd status`. `mjolnir-meshd id` binds the identity ULA and
  does not wait for a house `/128`. Example `~/.ssh/config`:
  ```
  Host gw            # the wired peer, after it has claimed
      HostName 10.42.x.1
  Host leaf          # mesh-only peer, reached through gw
      HostName 10.42.y.1
      ProxyJump gw
  ```
- **NOT the WAN** — OpenWrt firewalls SSH on the `wan` zone, so a node's upstream
  IP refuses `:22`. Use the LAN port or the mesh jump.

**`scp` to OpenWrt needs `-O`.** Dropbear has no SFTP subsystem, so a modern
`scp` (SFTP by default) fails with `sftp-server: not found`. Use `scp -O` (legacy
protocol) for any manual copy. `install-node.sh` already does, and lands the
binary via `.new`+`mv` so replacing the *running* binary doesn't hit `ETXTBSY`.

**Shared direct-link IP / host-key churn.** A fresh OpenWrt image and any node
that has not claimed still answer at `192.168.1.1`, so swapping which box is
cabled changes the SSH host key. Clear it first: `ssh-keygen -R 192.168.1.1`.
A claimed node answers at its own `10.42.x.1` and needs that address in
`known_hosts` (`StrictHostKeyChecking=accept-new` on the provision scripts).

**Update an in-place node.** Re-run `install-node.sh root@<ip>` (config is
preserved, the wpad swap is skipped, and a running meshd is restarted onto the
new binary automatically — with rollback to the previous binary if the mesh
doesn't come back). Verify: `sha256sum /usr/bin/mjolnir-meshd` matches
`deploy/openwrt/mjolnir-meshd-aarch64`.

**Recover / un-stick a node.** If a node hangs after enabling an experimental
flag (e.g. `lan_tunnels=1` hitting `mjolnir-mesh-qz9`), disable it and restart:
```sh
ssh root@<node> 'uci set mjolnir.meshd.lan_tunnels=0; uci commit mjolnir; service mjolnir-meshd restart'
```
During an apply the previous binary/configs/wpad live in
`/root/mjolnir-stage/backup/` and are restored automatically if the health gate
fails; a bad binary that *passes* the gate is still recovered by re-running
`install-node.sh` with a known-good build. Post-mortem: `cat
/root/mjolnir-stage/apply.log` (and `result`).

**`lan_tunnels` (experimental, default `0`).** `lan_tunnels=1` re-enables per-peer
iroh tunnels in LAN mode (the `mjolnir-mesh-auu` retest); needs `kmod-tun`. It
currently triggers a daemon hang shortly after a tunnel forms
(`mjolnir-mesh-qz9`) — keep it `0` for production until that's fixed.

## Configure & run

`install-node.sh` writes peers from the fleet inventory and starts the daemon.
What is left on the node is the options in `/etc/config/mjolnir` that are not
the peer list (name, gateway, mode). The id is stable, from the persistent secret:

```sh
ssh root@<node> 'mjolnir-meshd status --secret-file /etc/mjolnir/secret'
ssh root@<node> 'service mjolnir-meshd diag'
```

`backhaul_iface` stays `br-mesh` (the 802.11s bridge from `setup-wireless.sh`).
`br-lan` is a wired bench only. `mjolnir-meshd id` binds the identity ULA on
`br-mesh` and does not require a house `/128`. `status` does not open a socket.

The daemon defaults to LAN mode (shared-L2 babel, no per-peer tunnels) and the WorldTree Edge relay `https://edge.worldtree.network`. `--no-relay` or the `--lan` flag turns the relay off. UCI `mode internet` adds pkarr and per-peer tunnels. A UCI `relay` URL replaces Edge and also selects internet mode. meshd self-assigns its
`10.254.0.0/16` backhaul address on `backhaul_iface` and pins iroh's socket to
it, and seeds iroh's address book with every roster peer's fully derived
address — gossip dials need no discovery lookup at all (`mjolnir-mesh-0yb.1`;
mDNS remains a link-local bootstrap fallback only). Babel routes over the
backhaul as `type wired`, and meshd assigns
the claimed /24's `.1` on `client_iface` as a connected route babel redistributes
(`mjolnir-mesh-e4r`).

Notes:
- Runs as root (needs `CAP_NET_ADMIN` for the backhaul address + TUNs); fine on OpenWrt.
- Persistent `--secret-file` (default `/etc/mjolnir/secret`) → stable node id across reboots.
- For an internet/relay node, set `option mode 'internet'` (and optionally `option relay <url>`).

## Verify identity (mjolnir-mesh-0xu / mjolnir-mesh-auu)

Two routers in one mesh must run the **same binary**. `CARGO_PKG_VERSION` is
`0.1.0` for every build, so the startup banner also logs `MJOLNIR_BUILD` (git
short-SHA). Compare it across nodes before suspecting a transport bug:

```sh
ssh root@<node> 'logread -e "mjolnir-meshd starting"'   # version= build= must match every node
```

A clean SHA (no `-dirty`) means the deployed binary is traceable to a committed
source tree. Pair with a `sha256sum /usr/bin/mjolnir-meshd` check at deploy time.

## Diagnostics

`service mjolnir-meshd diag` (or `mjolnir-meshd status --secret-file <path>`) is a
read-only, daemon-free dump of ground truth: build stamp, node id, the derived
`10.254.x` backhaul address, every interface's IPv4 addresses (it flags a
dual-addressed backhaul interface — the `auu` failure mode where an extra address
leaks as a bogus next-hop), and the installed mesh-space kernel routes with their
next-hops. Use it to answer "is the backhaul addr up, did babel install routes and
via what next-hop" without grepping logs.

```sh
ssh root@<node> 'service mjolnir-meshd diag'
```

## Radio side (separate)

The 802.11s mesh + client AP config lives at the OpenWrt/wifi layer — see
`setup-wireless.sh` and the design note. meshd only needs the resulting `br-mesh`
L2 to exist.
