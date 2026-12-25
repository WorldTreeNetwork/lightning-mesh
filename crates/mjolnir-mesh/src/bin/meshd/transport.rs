//! Backhaul endpoint lifetime and an independent physical Babel underlay.
//! The endpoint binds the identity ULA, and also the house `/128` when that
//! address is already on `br-mesh`. A dial tries `ula_addr` of the peer and
//! `router_ula` for each guild id this node has learned.
use super::*;
use mjolnir_mesh::tun::underlay::{
    OUTER_MARK, OUTER_TABLE, on_link_backhaul_route, physical_peer_route, relay_routes,
};

/// Tokio handles detach on drop. Keep explicit cancellation ownership for every
/// task in one endpoint session, including tasks started before an early error.
#[derive(Default)]
pub(super) struct SessionTasks(Mutex<Vec<tokio::task::AbortHandle>>);
impl SessionTasks {
    pub(super) fn spawn<F>(&self, f: F) -> tokio::task::JoinHandle<F::Output>
    where
        F: std::future::Future + Send + 'static,
        F::Output: Send + 'static,
    {
        let handle = tokio::spawn(f);
        self.0.lock().unwrap().push(handle.abort_handle());
        handle
    }
}
impl Drop for SessionTasks {
    fn drop(&mut self) {
        for task in self.0.get_mut().unwrap().drain(..) {
            task.abort();
        }
    }
}

/// Identity address of a peer. Computed from the endpoint id alone.
pub(super) fn peer_backhaul_addr(peer: &str) -> Ipv6Addr {
    mjolnir_mesh::tun::ula_addr(peer)
}

/// Guild ids this node already has. The house file is the only source in
/// this change: zero or one id. A beacon is not a guild id.
pub(super) fn learned_guild_ids() -> Vec<[u8; 32]> {
    std::fs::read_to_string(mjolnir_mesh::tun::HOUSE_GUILD_PATH)
        .ok()
        .and_then(|text| mjolnir_mesh::tun::parse_house_guild_id(&text))
        .into_iter()
        .collect()
}

/// Bind for `id`, `listen`, `connect`, and the tun one-shots. The identity
/// ULA is enough. A house `/128` is added later by [`bind_plan`] when the
/// passed address is that ULA and the house address is usable. An explicit
/// `--bind` replaces this choice. A wildcard is rejected.
pub(super) fn oneshot_bind(
    node: &str,
    explicit: Option<SocketAddr>,
    kernel: &str,
    iface: &str,
    index: Option<u32>,
) -> Result<SocketAddr> {
    if let Some(addr) = explicit {
        anyhow::ensure!(!addr.ip().is_unspecified(), "wildcard --bind is forbidden");
        return Ok(addr);
    }
    let (addr, _) =
        mjolnir_mesh::tun::underlay::usable_backhaul_binding(node, kernel, iface, index)
            .context("identity ULA is not usable on br-mesh")?;
    Ok(SocketAddr::new(IpAddr::V6(addr), MESH_IROH_PORT))
}

/// Addresses to try for one peer. The identity ULA is always first. Each
/// learned guild then adds that guild's house `/128` for the same endpoint
/// id, including a guild that is not the peer's. Order is stable. Duplicates
/// are dropped.
pub(super) fn peer_attempt_addrs(peer: &str, guilds: &[[u8; 32]]) -> Vec<Ipv6Addr> {
    let mut out = vec![peer_backhaul_addr(peer)];
    for guild in guilds {
        let house = mjolnir_mesh::tun::router_ula(guild, peer);
        if !out.contains(&house) {
            out.push(house);
        }
    }
    out
}

/// One socket the endpoint should bind. A prefix of 0 is the single-address
/// `bind_addr` path. The identity ULA uses prefix 64 and is the default
/// route, so a peer house `/128` (a different `/48`) still has a socket.
/// A second socket is that house `/128` at prefix 128, not required and not
/// a default route.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct SocketBind {
    pub(super) addr: SocketAddr,
    pub(super) prefix_len: u8,
    pub(super) default_route: bool,
    pub(super) required: bool,
}

pub(super) fn bind_plan(
    node_id: &str,
    primary: SocketAddr,
    house: Option<SocketAddr>,
) -> Vec<SocketBind> {
    let identity = IpAddr::V6(mjolnir_mesh::tun::ula_addr(node_id));
    let primary_is_identity = primary.ip() == identity;
    let mut out = vec![SocketBind {
        addr: primary,
        prefix_len: if primary_is_identity { 64 } else { 0 },
        default_route: true,
        required: true,
    }];
    if primary_is_identity
        && let Some(house) = house
        && house.ip() != primary.ip()
        && !house.ip().is_unspecified()
    {
        out.push(SocketBind {
            addr: house,
            prefix_len: 128,
            default_route: false,
            required: false,
        });
    }
    out
}

/// Relays off: the identity `/64` or a Babel host route on `iface` covers
/// the identity address, or a Babel host route covers a learned house address.
pub(super) fn attempt_reachable(
    text: &str,
    identity: Ipv6Addr,
    houses: &[Ipv6Addr],
    iface: &str,
) -> bool {
    on_link_backhaul_route(text, identity, iface)
        || physical_peer_route(text, identity, iface)
        || houses
            .iter()
            .any(|house| physical_peer_route(text, *house, iface))
}

#[derive(Debug)]
pub(super) struct HouseDialGate {
    pub(super) no_relay: bool,
    pub(super) guild: Option<[u8; 32]>,
    pub(super) table: String,
    pub(super) iface: String,
}
impl HouseDialGate {
    pub(super) fn configured(no_relay: bool) -> Self {
        let guild = std::fs::read_to_string(mjolnir_mesh::tun::HOUSE_GUILD_PATH)
            .ok()
            .and_then(|s| mjolnir_mesh::tun::parse_house_guild_id(&s));
        Self {
            no_relay,
            guild,
            table: OUTER_TABLE.into(),
            iface: MESH_BRIDGE.into(),
        }
    }
}
impl iroh::endpoint::EndpointHooks for HouseDialGate {
    async fn before_connect(
        &self,
        remote: &EndpointAddr,
        _alpn: &[u8],
    ) -> iroh::endpoint::BeforeConnectOutcome {
        use iroh::endpoint::BeforeConnectOutcome::{Accept, Reject};
        // Relays are the off-link path. A missing guild must not refuse them.
        if !self.no_relay {
            return Accept;
        }
        let id = remote.id.to_string();
        let guilds = self.guild.into_iter().collect::<Vec<_>>();
        let attempts = peer_attempt_addrs(&id, &guilds);
        let identity = attempts[0];
        let houses = &attempts[1..];
        let routes = tokio::process::Command::new("ip")
            .args(["-6", "route", "show", "table", &self.table])
            .output()
            .await;
        let reachable = routes.is_ok_and(|out| {
            if !out.status.success() {
                return false;
            }
            let text = String::from_utf8_lossy(&out.stdout);
            attempt_reachable(&text, identity, houses, &self.iface)
        });
        if reachable { Accept } else { Reject }
    }
}

fn house_of(addr: Option<SocketAddr>) -> Option<Ipv6Addr> {
    match addr {
        Some(SocketAddr::V6(addr)) => Some(*addr.ip()),
        _ => None,
    }
}

fn binding_witness(node: &str) -> Option<(Ipv6Addr, u32)> {
    let kernel = std::fs::read_to_string("/proc/net/if_inet6").ok()?;
    let index = std::fs::read_to_string(format!("/sys/class/net/{MESH_BRIDGE}/ifindex"))
        .ok()
        .and_then(|s| s.trim().parse().ok());
    mjolnir_mesh::tun::underlay::usable_backhaul_binding(node, &kernel, MESH_BRIDGE, index)
}

pub(super) async fn supervised_mesh(cli: Cli, secret: SecretKey) -> Result<()> {
    let Command::Mesh {
        roster,
        peer,
        babel_config,
        client_iface,
        backhaul_iface,
        lan_tunnels,
        claims_file,
        directory_file,
        spool_dir,
        overlay,
        gateway,
        name,
    } = cli.command
    else {
        unreachable!()
    };
    anyhow::ensure!(
        backhaul_iface == MESH_BRIDGE,
        "house transport requires --backhaul-iface br-mesh"
    );
    if let Some(bind) = cli.bind {
        anyhow::ensure!(!bind.ip().is_unspecified(), "wildcard --bind is forbidden");
    }
    // Computed LAN (no --internet and no --relay) is the house default: shared
    // L2, no per-peer tunnels. It does not disable the relay. Explicit --lan
    // still implies --no-relay. An empty relay list is WorldTree Edge.
    let lan = cli.lan || !(cli.internet || !cli.relay.is_empty());
    let no_relay = cli.no_relay || cli.lan;
    let node = secret.public().to_string();
    // Kept only for the legacy directory/inventory column, never assigned,
    // bound, dialed, claimed, or used to index a connection.
    let legacy_column = mjolnir_mesh::tun::backhaul_addr(&node);
    let tasks = SessionTasks::default();
    tasks.spawn(reconcile_backhaul_addr(
        MESH_BRIDGE.to_owned(),
        legacy_column,
        mjolnir_mesh::tun::ula_addr(&node),
        node.clone(),
    ));
    tasks.spawn(led_status_loop(
        MESH_BRIDGE.to_owned(),
        mjolnir_mesh::tun::ula_addr(&node),
    ));
    // Starts before any endpoint/dial, and remains running while the house
    // address is absent. Its peer routes are learned, never synthesized.
    tasks.spawn(physical_babel(
        node.clone(),
        claims_file.clone(),
        babel_config.with_extension("underlay.conf"),
        gateway,
    ));
    let node_name = name
        .or_else(uci_node_name)
        .map(|n| n.trim().to_owned())
        .filter(|n| !n.is_empty());
    let mut guard = None;
    loop {
        let Some(witness) = binding_witness(&node) else {
            tokio::select! { _ = tokio::signal::ctrl_c() => return Ok(()), _ = tokio::time::sleep(Duration::from_secs(1)) => {} }
            continue;
        };
        if guard.is_none() {
            match OuterGuard::install(!no_relay).await {
                Ok(g) => guard = Some(g),
                Err(e) => {
                    warn!("outer route guard unavailable; endpoint stays closed: {e:#}");
                    tokio::select! { _ = tokio::signal::ctrl_c() => return Ok(()), _ = tokio::time::sleep(Duration::from_secs(3)) => {} }
                    continue;
                }
            }
        }
        let bind = cli
            .bind
            .unwrap_or(SocketAddr::new(IpAddr::V6(witness.0), MESH_IROH_PORT));
        let house =
            super::known_house_router(&node).map(|ip| SocketAddr::new(IpAddr::V6(ip), bind.port()));
        if let Some(g) = &mut guard {
            for sock in &bind_plan(&node, bind, house) {
                g.bind_route(sock.addr).await?;
            }
        }
        let endpoint =
            match build_endpoint(secret.clone(), no_relay, Some(bind), lan, &cli.relay).await {
                Ok(ep) => ep,
                Err(e) => {
                    warn!(%bind,"house bind failed without fallback: {e:#}");
                    tokio::time::sleep(Duration::from_secs(1)).await;
                    continue;
                }
            };
        if let Some(g) = &mut guard {
            for actual in endpoint.bound_sockets() {
                if let Err(e) = g.bind_route(actual).await {
                    endpoint.close().await;
                    return Err(e);
                }
            }
        }
        // Recheck after binding: DAD, guild replacement and interface loss may
        // have happened during builder initialization.
        if binding_witness(&node) != Some(witness)
            || super::known_house_router(&node) != house_of(house)
        {
            endpoint.close().await;
            continue;
        }
        let (stop_tx, stop_rx) = tokio::sync::watch::channel(false);
        let session = run_mesh(
            endpoint.clone(),
            no_relay,
            roster.clone(),
            peer.clone(),
            babel_config.clone(),
            client_iface.clone(),
            lan,
            lan_tunnels,
            Some(MESH_BRIDGE.to_owned()),
            claims_file.clone(),
            directory_file.clone(),
            spool_dir.clone(),
            overlay,
            gateway,
            node_name.clone(),
            legacy_column,
            load_claims(&claims_file),
            stop_rx,
        );
        tokio::pin!(session);
        let mut poll = tokio::time::interval(Duration::from_secs(1));
        let quit = loop {
            tokio::select! {
                result = &mut session => { endpoint.close().await; return result; }
                _ = tokio::signal::ctrl_c() => { break true; }
                _ = poll.tick() => {
                    if binding_witness(&node) != Some(witness)
                        || super::known_house_router(&node) != house_of(house)
                    {
                        break false;
                    }
                    if let Some(g) = &mut guard {
                        if let Err(e) = g.refresh().await { warn!("underlay route refresh failed: {e:#}"); break false; }
                    }
                }
            }
        };
        // Close first, then explicitly cancel all session tasks and keys before
        // the supervisor is allowed to bind a replacement endpoint.
        endpoint.close().await;
        let _ = stop_tx.send(true);
        session.await?;
        if quit {
            return Ok(());
        }
    }
}

const PHYSICAL_BABEL_DIR: &str = "/var/run/mjolnir";
const PHYSICAL_BABEL_PID: &str = "/var/run/mjolnir/babeld.underlay.pid";
const PHYSICAL_BABEL_STATE: &str = "/var/run/mjolnir/babeld.underlay.state";
/// Older builds passed `-I` with this flash path. It survives reboot and a
/// killed meshd, and babeld then refuses to start (`creat: File exists`) on
/// every retry.
const LEGACY_PHYSICAL_BABEL_PID: &str = "/etc/mjolnir/babeld.underlay.pid";

/// True when `pid` is a live physical underlay babeld (port 6697). Never
/// matches pid 1.
fn physical_babel_cmdline(pid: u32) -> bool {
    if pid <= 1 {
        return false;
    }
    let Ok(raw) = std::fs::read(format!("/proc/{pid}/cmdline")) else {
        return false;
    };
    let text = String::from_utf8_lossy(&raw);
    let args: Vec<&str> = text.split('\0').filter(|part| !part.is_empty()).collect();
    let babeld = args
        .iter()
        .any(|arg| arg.rsplit('/').next() == Some("babeld"));
    let underlay = args.windows(2).any(|pair| pair == ["-p", "6697"])
        || args.iter().any(|arg| arg.contains("babeld.underlay"));
    babeld && underlay
}

/// babeld 1.13 on this fleet does not create `-I`'s pidfile unless it
/// daemonises, and this supervisor keeps it in the foreground (`kill_on_drop`).
/// Record the child pid ourselves when the file is still missing after spawn.
fn record_babel_pid(path: &std::path::Path, pid: u32) -> std::io::Result<()> {
    if pid <= 1 || path.exists() {
        return Ok(());
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(path, format!("{pid}\n"))
}

/// SIGTERM every live underlay babeld. A `kill -9` of meshd skips
/// `kill_on_drop`, and with no pidfile the orphan would keep port 6697.
fn terminate_underlay_babelds() {
    let Ok(entries) = std::fs::read_dir("/proc") else {
        return;
    };
    for entry in entries.flatten() {
        let Ok(pid) = entry.file_name().to_string_lossy().parse::<u32>() else {
            continue;
        };
        if physical_babel_cmdline(pid) {
            let _ = std::process::Command::new("kill")
                .args(["-TERM", &pid.to_string()])
                .status();
        }
    }
}

/// Drop a babeld pidfile so the next `-I` creat succeeds. A live process is
/// signaled only when its command line is this underlay babeld.
fn reclaim_babel_pidfile(path: &std::path::Path) -> std::io::Result<()> {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(err) => return Err(err),
    };
    if let Ok(pid) = text.trim().parse::<u32>()
        && physical_babel_cmdline(pid)
    {
        let _ = std::process::Command::new("kill")
            .args(["-TERM", &pid.to_string()])
            .status();
    }
    match std::fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(err),
    }
}

/// A separate Babel instance has no overlay neighbor from which to learn a
/// recursive peer path. Its port and state are independent of procd Babel.
async fn physical_babel(node: String, claims_file: PathBuf, config: PathBuf, gateway: bool) {
    let mut child: Option<tokio::process::Child> = None;
    let mut applied = String::new();
    let mut admitted = AdmittedPrefixes::default();
    let mut last_start_error = String::new();
    loop {
        let claims = load_claims(&claims_file);
        let subnet = claims
            .values()
            .filter(|c| c.owner_node_id == node)
            .find_map(|c| match c.cidr {
                IpNet::V4(n) if !mjolnir_mesh::tun::in_backhaul_block(&n) => Some(n),
                _ => None,
            });
        if let Some(prefixes) = admitted.read_admitted_prefixes() {
            let conf = format!(
                "export-table {OUTER_TABLE}\nimport-table 254\n{}",
                render_babeld_conf(
                    &BabelConfigInputs::new(subnet, &[])
                        .l2_interfaces(&[MESH_BRIDGE])
                        .house_router(known_house_router(&node))
                        .admitted(&prefixes)
                        .gateway(gateway && local_egress().await.is_some_and(|e| e.healthy))
                )
            );
            let alive = child
                .as_mut()
                .is_some_and(|c| matches!(c.try_wait(), Ok(None)));
            if conf != applied || !alive {
                if let Some(mut old) = child.take() {
                    let _ = old.kill().await;
                    let _ = old.wait().await;
                }
                // SIGKILL cannot withdraw kernel routes. Clear only the
                // physical Babel routes in our private table before restart;
                // never flush main or rely on BusyBox's proto selector.
                for family in ["-4", "-6"] {
                    if let Ok(out) = tokio::process::Command::new("ip")
                        .args([family, "route", "show", "table", OUTER_TABLE])
                        .output()
                        .await
                    {
                        if out.status.success() {
                            for line in String::from_utf8_lossy(&out.stdout).lines() {
                                let fields: Vec<_> = line.split_whitespace().collect();
                                if fields.windows(2).any(|p| p == ["proto", "babel"])
                                    && fields.windows(2).any(|p| p == ["dev", MESH_BRIDGE])
                                {
                                    let mut args =
                                        vec![family, "route", "del", "table", OUTER_TABLE];
                                    args.extend(fields);
                                    let _ = ip(&args).await;
                                }
                            }
                        }
                    }
                }
                if let Some(parent) = config.parent() {
                    let _ = std::fs::create_dir_all(parent);
                }
                let _ = std::fs::create_dir_all(PHYSICAL_BABEL_DIR);
                // Orphans first, then unlink. babeld's own creat uses O_EXCL.
                terminate_underlay_babelds();
                tokio::time::sleep(Duration::from_millis(300)).await;
                for stale in [LEGACY_PHYSICAL_BABEL_PID, PHYSICAL_BABEL_PID] {
                    if let Err(err) = reclaim_babel_pidfile(std::path::Path::new(stale)) {
                        warn!(path = stale, "physical Babel pidfile reclaim failed: {err}");
                    }
                }
                match write_atomic_if_changed(&config, &conf) {
                    Ok(_) => {
                        match tokio::process::Command::new("babeld")
                            .args(["-p", "6697", "-c"])
                            .arg(&config)
                            .arg("-I")
                            .arg(PHYSICAL_BABEL_PID)
                            .arg("-S")
                            .arg(PHYSICAL_BABEL_STATE)
                            .kill_on_drop(true)
                            .spawn()
                        {
                            Ok(spawned) => {
                                // Let babeld creat the pidfile if this build does.
                                // The fleet binary does not, so record the child.
                                tokio::time::sleep(Duration::from_millis(200)).await;
                                if let Some(pid) = spawned.id()
                                    && let Err(err) = record_babel_pid(
                                        std::path::Path::new(PHYSICAL_BABEL_PID),
                                        pid,
                                    )
                                {
                                    warn!(%pid, "physical Babel pid record failed: {err}");
                                }
                                child = Some(spawned);
                                applied = conf;
                                last_start_error.clear();
                            }
                            Err(err) => {
                                let msg = err.to_string();
                                if msg != last_start_error {
                                    warn!("physical Babel start failed: {msg}");
                                    last_start_error = msg;
                                }
                            }
                        }
                    }
                    Err(err) => {
                        let msg = err.to_string();
                        if msg != last_start_error {
                            warn!("physical Babel config failed: {msg}");
                            last_start_error = msg;
                        }
                    }
                }
            }
        }
        tokio::time::sleep(Duration::from_secs(2)).await;
    }
}

/// nftables on the fleet (OpenWrt nft 1.1.6) rejects a `}` that shares a line
/// with a statement, so every brace in this script is on its own line.
fn transport_guard_rule(level: usize, cgroup: &str, mark: &str) -> String {
    format!(
        "\
table inet mjolnir_transport {{
  chain output {{
    type route hook output priority mangle; policy accept;
    socket cgroupv2 level {level} \"{cgroup}\" meta l4proto tcp meta mark set {mark};
    socket cgroupv2 level {level} \"{cgroup}\" udp sport != {{ 6696, 6697, 5353 }} meta mark set {mark};
  }}
}}
"
    )
}

/// Route locally generated transport packets through a separate FIB. Forwarded
/// inner packets have no socket/cgroup match and keep using the normal FIB.
/// cgroup v2 plus nft socket matching also covers Iroh's independently-created
/// relay TCP sockets; binding only the UDP source would not protect those.
struct OuterGuard {
    cgroup: Option<PathBuf>,
    original: Option<PathBuf>,
    routes: [Vec<Vec<String>>; 2],
    /// One pref-11999 rule per source address. The identity ULA and the house
    /// `/128` each need their own rule. Adding the second must not delete the first.
    bindings: Vec<(SocketAddr, bool)>,
}
fn bind_rule_args(bind: SocketAddr, action: &str, precise: bool) -> Vec<String> {
    let family = if bind.is_ipv4() { "-4" } else { "-6" };
    let mut args = vec![
        family.to_owned(),
        "rule".into(),
        action.into(),
        "pref".into(),
        "11999".into(),
        "iif".into(),
        "lo".into(),
        "from".into(),
        bind.ip().to_string(),
    ];
    if precise && bind.port() != 0 {
        args.extend([
            "ipproto".into(),
            "udp".into(),
            "sport".into(),
            bind.port().to_string(),
        ]);
    }
    args.extend(["lookup".into(), OUTER_TABLE.into()]);
    args
}

async fn ip(args: &[&str]) -> Result<()> {
    let out = tokio::process::Command::new("ip")
        .args(args)
        .output()
        .await?;
    anyhow::ensure!(
        out.status.success(),
        "ip {}: {}",
        args.join(" "),
        String::from_utf8_lossy(&out.stderr)
    );
    Ok(())
}
impl OuterGuard {
    async fn install(relays: bool) -> Result<Self> {
        let (cgroup, original) = if relays {
            let body = std::fs::read_to_string("/proc/self/cgroup")?;
            let current = body
                .lines()
                .find_map(|l| l.strip_prefix("0::"))
                .context("cgroup v2 is required for relay route isolation")?;
            let original = Path::new("/sys/fs/cgroup").join(current.trim_start_matches('/'));
            let cgroup = original.join(format!("mjolnir-transport-{}", std::process::id()));
            std::fs::create_dir_all(&cgroup).context("creating transport cgroup")?;
            (Some(cgroup), Some(original))
        } else {
            (None, None)
        };
        let mut guard = Self {
            cgroup,
            original,
            routes: Default::default(),
            bindings: Vec::new(),
        };
        // Install fail-closed terminal routes before the marking/rules. Main
        // WAN defaults can carry relay traffic, but never substitute for a
        // missing physical host route in the reserved house address space.
        for family in ["-4", "-6"] {
            let prefix = if family == "-4" {
                "10.254.0.0/16"
            } else {
                "fc00::/7"
            };
            ip(&[
                family,
                "route",
                "replace",
                "unreachable",
                prefix,
                "table",
                OUTER_TABLE,
                "metric",
                "42760",
            ])
            .await?;
            ip(&[
                family,
                "route",
                "replace",
                "unreachable",
                "default",
                "table",
                OUTER_TABLE,
                "metric",
                "42760",
            ])
            .await?;
        }
        guard.ensure_on_link().await?;
        guard.refresh().await?;
        for family in ["-4", "-6"] {
            // Remove only our exact rule, including leftovers from a crash.
            let _ = ip(&[
                family,
                "rule",
                "del",
                "pref",
                "12000",
                "fwmark",
                OUTER_MARK,
                "lookup",
                OUTER_TABLE,
            ])
            .await;
            ip(&[
                family,
                "rule",
                "add",
                "pref",
                "12000",
                "fwmark",
                OUTER_MARK,
                "lookup",
                OUTER_TABLE,
            ])
            .await?;
        }
        if let Some(cgroup) = &guard.cgroup {
            let relative = cgroup
                .strip_prefix("/sys/fs/cgroup")?
                .to_string_lossy()
                .trim_start_matches('/')
                .to_owned();
            let level = relative.split('/').count();
            let rule = transport_guard_rule(level, &relative, OUTER_MARK);
            let _ = tokio::process::Command::new("nft")
                .args(["delete", "table", "inet", "mjolnir_transport"])
                .output()
                .await;
            use std::process::Stdio;
            let mut cmd = tokio::process::Command::new("nft")
                .args(["-f", "-"])
                .stdin(Stdio::piped())
                .stderr(Stdio::piped())
                .kill_on_drop(true)
                .spawn()?;
            cmd.stdin.take().unwrap().write_all(rule.as_bytes()).await?;
            let out = cmd.wait_with_output().await?;
            anyhow::ensure!(
                out.status.success(),
                "nft transport guard (needs kmod-nft-socket): {}",
                String::from_utf8_lossy(&out.stderr)
            );
            std::fs::write(cgroup.join("cgroup.procs"), std::process::id().to_string())
                .context("moving daemon into transport cgroup")?;
        }
        Ok(guard)
    }
    // Native UDP must have a route at the initial lookup, before nft's output
    // hook. An exact source/port rule distinguishes outer UDP from forwarded
    // inner house-host packets, which retain the ordinary Babel FIB.
    async fn bind_route(&mut self, bind: SocketAddr) -> Result<()> {
        if self.bindings.iter().any(|(old, _)| *old == bind) {
            return Ok(());
        }
        // A port change for the same source replaces only that source's rule.
        if let Some(index) = self
            .bindings
            .iter()
            .position(|(old, _)| old.ip() == bind.ip() && *old != bind)
        {
            let (old, precise) = self.bindings.remove(index);
            self.delete_bind_rule(old, precise).await;
        }
        // A killed process does not run Drop, so the rule can already be there.
        self.delete_bind_rule(bind, false).await;
        let precise = bind.port() != 0 && self.add_bind_rule(bind, true).await.is_ok();
        if !precise {
            self.add_bind_rule(bind, false)
                .await
                .with_context(|| format!("installing the outer rule for {bind}"))?;
            warn!(
                "BusyBox ip has no ipproto/sport rule; outer lookup matches every packet from {bind}"
            );
        }
        self.bindings.push((bind, precise));
        Ok(())
    }

    async fn add_bind_rule(&self, bind: SocketAddr, precise: bool) -> Result<()> {
        let args = bind_rule_args(bind, "add", precise);
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        match ip(&args).await {
            Ok(()) => Ok(()),
            Err(e) if e.to_string().contains("File exists") => Ok(()),
            Err(e) => Err(e),
        }
    }

    async fn delete_bind_rule(&self, bind: SocketAddr, precise: bool) {
        for precise in [precise, !precise] {
            let args = bind_rule_args(bind, "del", precise);
            let args: Vec<&str> = args.iter().map(String::as_str).collect();
            while ip(&args).await.is_ok() {}
        }
    }

    async fn refresh(&mut self) -> Result<()> {
        for (slot, family) in ["-4", "-6"].into_iter().enumerate() {
            let out = tokio::process::Command::new("ip")
                .args([family, "route", "show", "table", "main"])
                .output()
                .await?;
            anyhow::ensure!(out.status.success(), "reading main underlay routes failed");
            let next = relay_routes(&String::from_utf8_lossy(&out.stdout));
            // Never flush by protocol: BusyBox ip ignores that selector.
            for old in &self.routes[slot] {
                if !next.contains(old) {
                    let mut args = vec![family, "route", "del", "table", OUTER_TABLE];
                    args.extend(old.iter().map(String::as_str));
                    let _ = ip(&args).await;
                }
            }
            for new in &next {
                let mut args = vec![family, "route", "replace", "table", OUTER_TABLE];
                args.extend(new.iter().map(String::as_str));
                ip(&args).await?;
            }
            self.routes[slot] = next;
        }
        self.ensure_on_link().await?;
        Ok(())
    }

    /// Identity `/64` on `br-mesh` beats `unreachable fc00::/7`. Peers are
    /// on-link. This is not a per-peer static host route.
    async fn ensure_on_link(&self) -> Result<()> {
        let prefix = mjolnir_mesh::tun::ula_link_prefix().to_string();
        ip(&[
            "-6",
            "route",
            "replace",
            &prefix,
            "dev",
            MESH_BRIDGE,
            "scope",
            "link",
            "table",
            OUTER_TABLE,
            "metric",
            "256",
        ])
        .await
    }
}
impl Drop for OuterGuard {
    fn drop(&mut self) {
        // Endpoint sessions are closed before this guard is released. A stale
        // FIB/rule is harmless without the uniquely owned output marking rule.
        if self.cgroup.is_some() {
            let _ = std::process::Command::new("nft")
                .args(["delete", "table", "inet", "mjolnir_transport"])
                .output();
        }
        for (bind, precise) in &self.bindings {
            for precise in [*precise, !precise] {
                let args = bind_rule_args(*bind, "del", precise);
                let _ = std::process::Command::new("ip").args(args).output();
            }
        }
        if let Some(original) = &self.original {
            let _ = std::fs::write(
                original.join("cgroup.procs"),
                std::process::id().to_string(),
            );
        }
        if let Some(cgroup) = &self.cgroup {
            let _ = std::fs::remove_dir(cgroup);
        }
    }
}

#[cfg(test)]
#[path = "transport_tests.rs"]
mod tests;
