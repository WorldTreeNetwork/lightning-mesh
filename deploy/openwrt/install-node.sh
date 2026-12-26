#!/usr/bin/env bash
# Stage mjolnir-meshd + deps on an OpenWrt node, then apply DETACHED with a
# health-gated auto-rollback (mjolnir-mesh-6e5). Idempotent — safe to re-run,
# and re-runs no longer bounce wifi (the wpad swap is skipped once done).
#
# Safe to run IN-BAND — over the 802.11s mesh or the wifi being reconfigured.
# Everything is staged first (including prefetched packages, so no internet is
# needed mid-apply), then /root/mjolnir-stage/mjolnir-apply runs on the node
# under setsid: your SSH session dying during the wifi bounce doesn't matter.
# The applier health-checks the mesh afterwards and rolls back to the previous
# config/binary/wpad if it doesn't come back; this script polls for the result.
# On OK it rewrites `list peer` from the fleet inventory and starts
# mjolnir-meshd. Ethernet at 192.168.1.1 is the recovery of last resort.
#
# Usage:  deploy/openwrt/install-node.sh [options] root@<node-ip>
#   --wireless FILE      also run setup-wireless.sh under the applier, with FILE
#                        sourced as its env (MESH_ID/MESH_KEY/CLIENT_KEY/...)
#   --stage-only         stage everything but don't trigger the apply
#   --health-timeout N   seconds the applier waits for the mesh to come back
#                        before rolling back (default 120)
#   --pkg-cache DIR      local package cache (default deploy/openwrt/pkg-cache).
#                        Filled from any node that can reach the feeds; pushed
#                        to nodes that can't (e.g. a fresh box with no WAN).
set -euo pipefail

# Drop package files the fleet no longer installs.
# *.ipk is the OpenWrt 24.10 opkg set. kernel and kmod-* filenames embed the
# kernel release; only the newest release stays, so an older kmod cannot sort
# ahead of the one apk will accept. Distinct vermagic builds of that release
# (kernel-<rel>~<hash>-r1.apk) all stay — kmod filenames do not carry the hash.
# Every other package keeps the highest version (sort -V).
pkg_cache_prune() {
	local dir="$1"
	[ -d "$dir" ] || return 0
	local f base name ver rel maxrel top old n v maxver maxfile
	local -a apks keep names
	local nullglob_was=0
	shopt -q nullglob && nullglob_was=1
	shopt -s nullglob
	for f in "$dir"/*.ipk; do
		echo "   cache drop $(basename "$f")"
		rm -f -- "$f"
	done
	apks=("$dir"/*.apk)
	[ "$nullglob_was" = 1 ] || shopt -u nullglob
	[ "${#apks[@]}" -gt 0 ] || return 0

	maxrel=""
	for f in "${apks[@]}"; do
		base=$(basename "$f" .apk)
		[[ "$base" =~ ^(.+)-([0-9].*)$ ]] || continue
		name="${BASH_REMATCH[1]}"
		ver="${BASH_REMATCH[2]}"
		case "$name" in
			kernel|kmod-*) ;;
			*) continue ;;
		esac
		[[ "$ver" =~ ^([0-9]+\.[0-9]+\.[0-9]+) ]] || continue
		rel="${BASH_REMATCH[1]}"
		if [ -z "$maxrel" ] || [ "$(printf '%s\n%s\n' "$rel" "$maxrel" | sort -V | tail -n 1)" = "$rel" ]; then
			maxrel="$rel"
		fi
	done

	keep=()
	for f in "${apks[@]}"; do
		base=$(basename "$f" .apk)
		if [[ "$base" =~ ^(.+)-([0-9].*)$ ]]; then
			name="${BASH_REMATCH[1]}"
			ver="${BASH_REMATCH[2]}"
		else
			keep+=("$f")
			continue
		fi
		case "$name" in
			kernel|kmod-*)
				rel=""
				[[ "$ver" =~ ^([0-9]+\.[0-9]+\.[0-9]+) ]] && rel="${BASH_REMATCH[1]}"
				if [ -n "$maxrel" ] && [ "$rel" != "$maxrel" ]; then
					echo "   cache drop $(basename "$f")"
					rm -f -- "$f"
					continue
				fi
				;;
		esac
		keep+=("$f")
	done

	# bash 3.2 (macOS /bin/bash) has no associative arrays. Unique names,
	# then keep the highest version of each. kernel stays as-is (vermagic).
	names=()
	for f in "${keep[@]}"; do
		[ -f "$f" ] || continue
		base=$(basename "$f" .apk)
		[[ "$base" =~ ^(.+)-([0-9].*)$ ]] || continue
		name="${BASH_REMATCH[1]}"
		[ "$name" = kernel ] && continue
		# Pruned as a set below, never one by one.
		case " $WPAD_SET " in *" $name "*) continue ;; esac
		n=0
		for old in "${names[@]+"${names[@]}"}"; do
			[ "$old" = "$name" ] && n=1 && break
		done
		[ "$n" = 1 ] || names+=("$name")
	done
	for name in "${names[@]+"${names[@]}"}"; do
		maxver=""
		maxfile=""
		for f in "${keep[@]}"; do
			[ -f "$f" ] || continue
			base=$(basename "$f" .apk)
			[[ "$base" =~ ^(.+)-([0-9].*)$ ]] || continue
			n="${BASH_REMATCH[1]}"
			v="${BASH_REMATCH[2]}"
			[ "$n" = "$name" ] || continue
			if [ -z "$maxver" ]; then
				maxver="$v"
				maxfile="$f"
				continue
			fi
			top="$(printf '%s\n%s\n' "$v" "$maxver" | sort -V | tail -n 1)"
			if [ "$top" = "$v" ] && [ "$v" != "$maxver" ]; then
				echo "   cache drop $(basename "$maxfile")"
				rm -f -- "$maxfile"
				maxver="$v"
				maxfile="$f"
			elif [ "$v" != "$maxver" ]; then
				echo "   cache drop $(basename "$f")"
				rm -f -- "$f"
			fi
		done
	done
	wpad_set_prune "$dir"
}

# After a prune, drop staged package files the cache no longer keeps so the
# next pull does not put them back.
pkg_cache_trim_stage() {
	local dir="$1" host="$2" stage="$3"
	[ -d "$dir" ] || return 0
	{
		local f
		for f in "$dir"/*.apk; do
			[ -f "$f" ] || continue
			basename "$f"
		done
	} | ssh -o BatchMode=yes -o ConnectTimeout=6 "$host" "cat > /tmp/mjolnir-cache-keep
cd '$stage/pkgs' 2>/dev/null || exit 0
for f in *; do
  [ -f \"\$f\" ] || continue
  case \"\$f\" in
    *.apk|*.ipk) ;;
    *) continue ;;
  esac
  grep -qxF \"\$f\" /tmp/mjolnir-cache-keep || rm -f \"\$f\"
done
rm -f /tmp/mjolnir-cache-keep"
}

DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
# shellcheck source=fleet-file.sh
source "$DIR/fleet-file.sh"
# shellcheck source=pkg-set.sh
source "$DIR/pkg-set.sh"
# shellcheck source=ssh-cable.sh
source "$DIR/ssh-cable.sh"
fleet_use_cable
CONF="$(fleet_conf "$DIR")"
BIN="${MJOLNIR_MESHD_BIN:-$DIR/mjolnir-meshd-aarch64}"
TXN_BIN="${MJOLNIR_TXN_BIN:-$DIR/mjolnir-txn-aarch64}"
# mjolnir-hello (S7, mjolnir-mesh-eei): OPTIONAL front desk binary. Unlike BIN
# above, its absence is not fatal — a node runs the mesh fine without it. See
# README.md "Build the hello front desk" for the (currently manual/documented)
# cross-build step.
HELLO_BIN="${MJOLNIR_HELLO_BIN:-$DIR/mjolnir-hello-aarch64}"
# Sim lab may stage a marker-guarding wrapper; stock script still copied as
# setup-wireless.stock.sh so the wrapper can exec it. Metal default is stock.
SETUP_WIRELESS="${SETUP_WIRELESS:-$DIR/setup-wireless.sh}"
STAGE=/root/mjolnir-stage
# wpad-basic is rollback fuel. hostapd-common is the exact revision wpad-mesh
# pins (a stock 25.12 image ships an older one). libatomic1 is the offline
# dep of libiperf3 that the target index does not always locate.
PKGS="babeld kmod-tun kmod-nft-socket wpad-mesh-mbedtls wpad-basic-mbedtls hostapd-common libatomic1 iperf3"
# Drivers for every supported USB dongle ride along on every node (fleet
# plug-and-play: a dongle plugged in the FIELD needs no download). The table
# in files/usr/sbin/mjolnir-dongle is the single source of truth.
PKGS="$PKGS $(sh "$DIR/files/usr/sbin/mjolnir-dongle" packages)"

HOST=""
WIRELESS_ENV=""
STAGE_ONLY=0
HEALTH_TIMEOUT=120
PKG_CACHE="$DIR/pkg-cache"
while [ $# -gt 0 ]; do
	case "$1" in
		--wireless)       WIRELESS_ENV="${2:?--wireless needs a file}"; shift 2 ;;
		--stage-only)     STAGE_ONLY=1; shift ;;
		--health-timeout) HEALTH_TIMEOUT="${2:?--health-timeout needs seconds}"; shift 2 ;;
		--pkg-cache)      PKG_CACHE="${2:?--pkg-cache needs a dir}"; shift 2 ;;
		-*)               echo "unknown option: $1" >&2; exit 2 ;;
		*)                HOST="$1"; shift ;;
	esac
done
[ -n "$HOST" ] || { echo "usage: install-node.sh [options] root@<node-ip>"; exit 2; }
[ -f "$BIN" ] || { echo "binary missing — run deploy/openwrt/build.sh first"; exit 1; }
[ -f "$TXN_BIN" ] || { echo "mandatory transaction helper missing: $TXN_BIN"; exit 1; }
[ -z "$WIRELESS_ENV" ] || [ -f "$WIRELESS_ENV" ] || { echo "--wireless file not found: $WIRELESS_ENV"; exit 1; }

# ---- stage: push everything (scp -O: dropbear has no sftp-server) ------------
echo ">> staging payload -> $HOST:$STAGE"
ssh "$HOST" "mkdir -p $STAGE/pkgs"
scp -O "$BIN"                                  "$HOST:$STAGE/mjolnir-meshd"
scp -O "$TXN_BIN"                              "$HOST:$STAGE/mjolnir-txn"
scp -O "$DIR/files/etc/init.d/mjolnir-meshd"   "$HOST:$STAGE/init.d-mjolnir-meshd"
scp -O "$DIR/files/etc/init.d/mjolnir-babeld"  "$HOST:$STAGE/init.d-mjolnir-babeld"
scp -O "$DIR/files/etc/init.d/mjolnir-txn-restore" "$HOST:$STAGE/init.d-mjolnir-txn-restore"
scp -O "$DIR/files/etc/init.d/mjolnir-txn-verify"  "$HOST:$STAGE/init.d-mjolnir-txn-verify"
scp -O "$DIR/files/etc/config/mjolnir"         "$HOST:$STAGE/config-mjolnir"
scp -O "$DIR/setup-wireless.sh"                "$HOST:$STAGE/setup-wireless.stock.sh"
scp -O "$SETUP_WIRELESS"                       "$HOST:$STAGE/setup-wireless.sh"
scp -O "$DIR/files/usr/sbin/mjolnir-apply"     "$HOST:$STAGE/mjolnir-apply"
scp -O "$DIR/files/usr/sbin/mjolnir-dongle"    "$HOST:$STAGE/mjolnir-dongle"
scp -O "$DIR/files/etc/hotplug.d/usb/70-mjolnir-dongle" "$HOST:$STAGE/hotplug-usb-mjolnir-dongle"
scp -O "$DIR/files/etc/init.d/mjolnir-hello"   "$HOST:$STAGE/init.d-mjolnir-hello"
scp -O "$DIR/files/etc/init.d/iperf3-server"   "$HOST:$STAGE/init.d-iperf3-server"
scp -O "$DIR/files/usr/sbin/mjolnir-wan-admin" "$HOST:$STAGE/mjolnir-wan-admin"
scp -O "$DIR/files/etc/rc.wps/00-mjolnir-wan-admin" "$HOST:$STAGE/rc.wps-00-mjolnir-wan-admin"
scp -O "$DIR/files/etc/dropbear/authorized_keys" "$HOST:$STAGE/authorized_keys"
ssh "$HOST" "chmod +x $STAGE/mjolnir-apply $STAGE/mjolnir-txn"

# mjolnir-hello binary is OPTIONAL (mjolnir-mesh-eei) — stage it only if a
# local cross-build exists; the applier installs/enables it iff staged AND
# /etc/config/mjolnir has 'option enabled 1' in its 'hello' section.
if [ -f "$HELLO_BIN" ]; then
	echo ">> staging mjolnir-hello (optional front desk)"
	scp -O "$HELLO_BIN" "$HOST:$STAGE/mjolnir-hello"
else
	echo "WARNING: $HELLO_BIN is missing, so this install does not ship mjolnir-hello." >&2
	echo "WARNING: the node runs the mesh with no front desk. Build it with deploy/openwrt/build-hello.sh, then re-run the install." >&2
fi

RUN_WIRELESS=0
if [ -n "$WIRELESS_ENV" ]; then
	scp -O "$WIRELESS_ENV" "$HOST:$STAGE/wireless.env"
	RUN_WIRELESS=1
fi

# ---- package cache: keep only files a current node can install ---------------
mkdir -p "$PKG_CACHE"
echo ">> pruning $PKG_CACHE"
pkg_cache_prune "$PKG_CACHE"

# ---- prefetch packages on the node while connectivity is still good ----------
# The apply may bounce the radio that IS this node's egress (mesh-fed nodes),
# so packages must be local files before anything disruptive starts. apk names
# files name-version.apk, opkg names them name_version_arch.ipk.
echo ">> prefetching packages on the node ($PKGS)"
# Already-installed packages are left alone. A leaf with no feed (m3000-b at
# Embassy) otherwise sits in `apk fetch` until every mirror times out, and
# pkg_ensure treats an installed name as done. A package that is neither
# staged nor installed gets one bounded fetch: these images have no timeout(1).
WPAD_CACHED="$(wpad_set_version "$PKG_CACHE")"
MISSING=$(ssh "$HOST" "
cd $STAGE/pkgs
pkg_installed() {
	if command -v apk >/dev/null 2>&1; then
		apk info -e \"\$1\" >/dev/null 2>&1
	else
		opkg list-installed 2>/dev/null | grep -q \"^\$1 \"
	fi
}
run_bounded() {
	\"\$@\" >/dev/null 2>&1 &
	_pid=\$!
	_i=0
	while [ \"\$_i\" -lt 25 ]; do
		kill -0 \$_pid 2>/dev/null || break
		_i=\$((_i + 1))
		sleep 1
	done
	if kill -0 \$_pid 2>/dev/null; then
		kill \$_pid 2>/dev/null || true
		sleep 1
		kill -9 \$_pid 2>/dev/null || true
		wait \$_pid 2>/dev/null || true
		return 1
	fi
	wait \$_pid
}
missing=''
need_fetch=0
for p in $PKGS; do
	ls \"\$p\"-[0-9]*.apk \"\$p\"_*.ipk >/dev/null 2>&1 && continue
	pkg_installed \"\$p\" && continue
	need_fetch=1
done
if [ \"\$need_fetch\" = 1 ]; then
	if command -v apk >/dev/null 2>&1; then run_bounded apk update || true; else run_bounded opkg update || true; fi
	for p in $PKGS; do
		ls \"\$p\"-[0-9]*.apk \"\$p\"_*.ipk >/dev/null 2>&1 && continue
		pkg_installed \"\$p\" && continue
		if command -v apk >/dev/null 2>&1; then
			# -R pulls dependencies too (kmods need their -lib/firmware deps for a
			# no-network install later); fall back for apk builds without it
			run_bounded apk fetch -R -o . \"\$p\" || run_bounded apk fetch -o . \"\$p\" || missing=\"\$missing \$p\"
		else
			run_bounded opkg download \"\$p\" || missing=\"\$missing \$p\"
		fi
	done
fi
# The three wpad packages must share one revision. The fetches above skip what
# is staged or installed, so a newer feed can leave a mixed set: refetch all.
whole=''
for f in hostapd-common-[0-9]*.apk; do
	v=\"\${f#hostapd-common-}\"
	[ -f \"wpad-basic-mbedtls-\$v\" ] && [ -f \"wpad-mesh-mbedtls-\$v\" ] && whole=1
done
if [ -z \"\$whole\" ] && [ '$WPAD_CACHED' = '' ] && command -v apk >/dev/null 2>&1; then
	[ \"\$need_fetch\" = 1 ] || run_bounded apk update || true
	run_bounded apk fetch -o . $WPAD_SET || true
fi
echo \"\$missing\"")

# Top up the node's stage from the local cache: push EVERY cached file the
# node doesn't have staged, not just the packages that failed to fetch —
# 'apk add --no-network' resolves dependencies only among files it can see,
# so kmod dependency CLOSURES must be present as staged files on feed-less
# nodes (mjolnir-mesh-9dj). Staging is cheap and harmless; only packages
# named by the applier ever get INSTALLED.
REMOTE_HAVE=$(ssh "$HOST" "ls $STAGE/pkgs 2>/dev/null" || true)
TO_PUSH=()
for f in "$PKG_CACHE"/*.apk "$PKG_CACHE"/*.ipk; do
	[ -f "$f" ] || continue
	grep -qxF "$(basename "$f")" <<<"$REMOTE_HAVE" || TO_PUSH+=("$f")
done
if [ "${#TO_PUSH[@]}" -gt 0 ]; then
	echo "   pushing ${#TO_PUSH[@]} cached package(s) the node lacks (incl. dependency closures)"
	scp -O "${TO_PUSH[@]}" "$HOST:$STAGE/pkgs/"
fi

# Anything REQUIRED but still nowhere (not fetched, not in cache, not installed)?
if [ -n "${MISSING// /}" ]; then
	for p in $MISSING; do
		# NB: not `ls glob1 glob2` — ls exits non-zero if ANY glob stays
		# unmatched-literal, so the never-matching .ipk glob on apk systems
		# would mask a perfectly good .apk hit (misleading WARNs).
		in_cache=0
		for f in "$PKG_CACHE/$p"-[0-9]*.apk "$PKG_CACHE/$p"_*.ipk; do
			[ -f "$f" ] && { in_cache=1; break; }
		done
		[ "$in_cache" = 1 ] && continue
		if ssh "$HOST" "command -v apk >/dev/null 2>&1 && apk info -e '$p' >/dev/null 2>&1 || opkg list-installed 2>/dev/null | grep -q '^$p '"; then
			echo "   $p: not prefetched, but already installed on the node — ok"
		else
			echo "   WARN: $p unavailable (no feeds on node, not in cache, not installed)."
			echo "         The applier will warn/skip or refuse depending on the package."
		fi
	done
fi

# Pull whatever the node has back into the cache, so the NEXT no-WAN box works,
# then drop anything the prune rule rejects (an old stage would refill it).
# A failed pull leaves the node's stage alone: trimming against a cache that
# missed this fetch would delete the only local copy of a package.
mkdir -p "$PKG_CACHE"
if scp -O "$HOST:$STAGE/pkgs/*" "$PKG_CACHE/" 2>/dev/null; then
	pkg_cache_prune "$PKG_CACHE"
	pkg_cache_trim_stage "$PKG_CACHE" "$HOST" "$STAGE"
	[ -n "$(wpad_set_version "$PKG_CACHE")" ] \
		|| echo "   WARN: the cache has no matching hostapd-common + wpad set; an offline fresh box cannot be installed from it" >&2
else
	echo ">> package pull-back failed; node's stage left as staged"
fi

# ---- applier parameters -------------------------------------------------------
ssh "$HOST" "cat > $STAGE/apply.env" <<EOF
HEALTH_TIMEOUT=$HEALTH_TIMEOUT
RUN_WIRELESS=$RUN_WIRELESS
EOF

if [ "$STAGE_ONLY" = 1 ]; then
	cat <<EOF
>> staged only. Trigger the apply yourself with:
     ssh $HOST 'setsid $STAGE/mjolnir-apply </dev/null >$STAGE/apply.log 2>&1 &'
   then watch for $STAGE/result (OK / ROLLED_BACK / FAILED).
EOF
	exit 0
fi

# ---- detach the applier: it must survive this SSH session dying ---------------
echo ">> launching detached apply (health timeout ${HEALTH_TIMEOUT}s)"
ssh "$HOST" "rm -f $STAGE/result
if command -v setsid >/dev/null 2>&1; then
	(setsid $STAGE/mjolnir-apply </dev/null >$STAGE/apply.log 2>&1 &)
else
	(nohup $STAGE/mjolnir-apply </dev/null >$STAGE/apply.log 2>&1 &)
fi"

# ---- poll for the result over reconnecting SSH --------------------------------
# The connection WILL drop if the apply bounces the radio we're riding — that's
# expected; keep reconnecting until the applier reports, or we give up. The
# applier ALWAYS writes $STAGE/result (OK or rolled-back), so an unreadable
# result means THIS machine can't reach the node yet, NOT that the apply failed
# (mjolnir-mesh-3wj). Two things bit us in the field: the poll gave up too early,
# and when the ProxyJump hops through a node that is itself bouncing its wifi,
# the transit path can stay down PAST the window even though the result exists.
# Fix: a generous main window, then a longer-timeout GRACE re-read before we ever
# declare failure.
read_result() { # $1 = ConnectTimeout secs
	ssh -o BatchMode=yes -o ConnectTimeout="$1" "$HOST" "cat $STAGE/result 2>/dev/null" 2>/dev/null || true
}
echo ">> waiting for result (SSH may drop and reconnect — that's normal in-band)"
DEADLINE=$(( $(date +%s) + HEALTH_TIMEOUT + 300 ))
RES=""
while [ "$(date +%s)" -lt "$DEADLINE" ]; do
	RES=$(read_result 5)
	[ -n "$RES" ] && break
	sleep 5
done

# Grace re-read: a leaf/transit node can be slow to rejoin the mesh after its
# wifi bounce, so the result may only become READABLE now. Keep trying with a
# longer connect timeout before concluding anything.
if [ -z "$RES" ]; then
	echo ">> no result readable after $((HEALTH_TIMEOUT + 300))s — the node may still be"
	echo ">> rejoining the mesh (transit can lag a wifi bounce). Grace re-read up to 180s..."
	GRACE_DEADLINE=$(( $(date +%s) + 180 ))
	while [ "$(date +%s)" -lt "$GRACE_DEADLINE" ]; do
		RES=$(read_result 10)
		[ -n "$RES" ] && { echo ">> result readable now — it was just transit lag, not a failure"; break; }
		sleep 10
	done
fi

if [ -z "$RES" ]; then
	cat <<EOF
>> STILL NO RESULT after $((HEALTH_TIMEOUT + 480))s. IMPORTANT: the applier writes
   $STAGE/result even on rollback, so an unreadable result means this machine cannot
   reach the node yet (transit still down) — it does NOT by itself mean the apply failed.
   Check the node directly before assuming the worst:
   - read it:   ssh $HOST 'cat $STAGE/result; tail -40 $STAGE/apply.log'
                (if it says 'OK: applied', the node is fine — it just rejoined slowly)
   - recovery of last resort: ethernet LAN port, root@192.168.1.1
EOF
	exit 1
fi

echo ">> $RES"
echo ">> apply log tail:"
ssh -o BatchMode=yes -o ConnectTimeout=5 "$HOST" "tail -25 $STAGE/apply.log" 2>/dev/null || true

case "$RES" in
	OK*)
		# `status` prints the id from the secret. `mjolnir-meshd id` opens an
		# endpoint and exits until a house /128 is usable on br-mesh. The
		# secret is written on first start, which is after this apply on a
		# fresh box, so start once and poll. A node id that is not in the
		# inventory yet must not be rendered: an empty peer script would
		# delete whatever list is already there.
		echo ">> reading node id from mjolnir-meshd status"
		ssh -o BatchMode=yes -o ConnectTimeout=8 "$HOST" \
			'/etc/init.d/mjolnir-meshd enable; /etc/init.d/mjolnir-meshd start' || true
		rendered=0
		node_id=""
		attempt=0
		while [ "$attempt" -lt 8 ]; do
			attempt=$((attempt + 1))
			node_id=$(ssh -o BatchMode=yes -o ConnectTimeout=6 "$HOST" \
				'mjolnir-meshd status --secret-file /etc/mjolnir/secret' \
				| sed -n 's/^  node id:  \([0-9a-fA-F]\{64\}\)$/\1/p' || true)
			fleet_valid_node_id "$node_id" && break
			node_id=""
			sleep 2
		done
		if fleet_valid_node_id "$node_id" && fleet_member_group "$CONF" "$node_id" >/dev/null; then
			echo ">> rendering inventory peers on $HOST"
			fleet_render_peers "$CONF" "$node_id" "$HOST"
			rendered=1
		elif fleet_valid_node_id "$node_id"; then
			echo ">> peer render skipped on $HOST: $node_id is not in $CONF yet"
			echo ">> enroll it with deploy/openwrt/provision/enroll.sh, which renders peers"
		else
			echo ">> peer render skipped on $HOST: status did not print a node id"
		fi
		# update-fleet.sh rewrites this same list and starts meshd once.
		# A direct install starts it here, including when no peers were written.
		if [ "${MJOLNIR_FLEET_ROLLOUT:-0}" = 1 ] && [ "$rendered" = 1 ]; then
			echo ">> mjolnir-meshd start is the next step in update-fleet.sh"
		else
			echo ">> starting mjolnir-meshd on $HOST"
			fleet_restart_meshd "$HOST" \
				|| echo "WARNING: meshd has not opened UDP 49737 yet; a fresh box can need a minute. Check: logread -e mjolnir-meshd" >&2
		fi
		cat <<EOF
>> done on $HOST.
   Peers are the other members of this node's group in $CONF.
   The daemon is started with that list.
   This node's id: ${node_id:-<not read>}
   If that id is not a member line in the inventory yet, add it and run
   update-fleet.sh so the routers already in the file learn it.
   backhaul_iface stays 'br-mesh' (pass --wireless, or /root/setup-wireless.sh).
EOF
		;;
	*)
		echo ">> apply did NOT stick — the node restored its previous config. Full log:"
		echo "     ssh $HOST 'cat $STAGE/apply.log'"
		exit 1
		;;
esac
