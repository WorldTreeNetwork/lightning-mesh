#!/usr/bin/env bash
# A Mac cabled to one node but online through Wi-Fi routes the other nodes'
# 10.42 addresses to Wi-Fi. Source this and call `fleet_use_cable`: ssh and scp
# to 10.42.* then leave by the cable, and FLEET_CABLE_IFACE names it for curl.
#
# macOS only. It keeps a default route per interface, so binding is enough.
# Linux does not; add a route there. FLEET_CABLE_IFACE=<iface> forces one, and
# FLEET_CABLE_IFACE=none turns this off. provision/ has its own --bind-iface.

# stdin: `ifconfig -a`. $1: default-route interface. Prints the one other
# interface holding a 10.42 address; nothing when there is none or several, or
# when the default route is itself a mesh client.
fleet_pick_cable() {
	awk -v def="$1" '
		/^[^ \t]/ { iface = $1; sub(/:$/, "", iface) }
		$1 == "inet" && $2 ~ /^10\.42\./ {
			if (iface == def) mesh_default = 1
			else if (!(iface in seen)) { seen[iface] = 1; pick = iface; n++ }
		}
		END { if (!mesh_default && n == 1) print pick }'
}

fleet_use_cable() {
	local dir
	[ -z "${FLEET_SSH_BIN:-}" ] || return 0
	[ -z "${PROVISION_BIND_IFACE:-}" ] || return 0
	[ "$(uname -s)" = Darwin ] || return 0
	if [ -z "${FLEET_CABLE_IFACE:-}" ]; then
		FLEET_CABLE_IFACE="$(ifconfig -a | fleet_pick_cable "$(route -n get default 2>/dev/null | awk '/interface:/ { print $2; exit }')")"
	fi
	if [ -z "$FLEET_CABLE_IFACE" ] || [ "$FLEET_CABLE_IFACE" = none ]; then
		FLEET_CABLE_IFACE=""
		return 0
	fi
	dir="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
	FLEET_SSH_BIN="$(command -v ssh)"
	FLEET_SCP_BIN="$(command -v scp)"
	export FLEET_CABLE_IFACE FLEET_SSH_BIN FLEET_SCP_BIN
	export PATH="$dir/cable-bin:$PATH"
	echo ">> mesh cable is $FLEET_CABLE_IFACE; using it for 10.42 addresses" >&2
}
