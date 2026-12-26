#!/usr/bin/env bash
# Fleet-wide post-rollout validation: build stamp, node id vs the inventory,
# meshd endpoint, claim convergence (pt9), and collision events.
# Read-only; safe to run any time. Pairs with update-fleet.sh.
#
# Lessons baked in (learned the hard way during the pt9 rollout):
# - identity via `service mjolnir-meshd diag` (explicit --secret-file from UCI).
#   Bare `mjolnir-meshd status` is now also safe: it resolves the UCI
#   secret_file itself and prints `node id: UNKNOWN` when none is found, rather
#   than inventing an EPHEMERAL identity with a plausible-but-wrong backhaul
#   address (the pt9 friction that filed bead dbv, since fixed). diag stays the
#   convention for consistency with the service.
# - logread output carries ANSI escapes that break naive greps (bead 3xb);
#   strip them before matching.
# - the inventory is read on FD 3 — ssh inside the loop would otherwise eat
#   the remaining lines from stdin (same guard as update-fleet.sh).
set -uo pipefail

DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
# shellcheck source=fleet-file.sh
source "$DIR/fleet-file.sh"
# shellcheck source=ssh-cable.sh
source "$DIR/ssh-cable.sh"
fleet_use_cable
CONF="$(fleet_conf "$DIR")"

FLEET=0 FAIL=0
while IFS='|' read -r -u3 name addr node_id model notes _group; do
	case "$(fleet_kind "$name" "$addr" "$node_id")" in
		skip) continue ;;
		pending)
			echo "===== $name (pending — no node id, not validated)"
			continue
			;;
	esac
	FLEET=$((FLEET + 1))
	dial="$(fleet_dial_addr "$node_id" "$addr")"
	echo "===== $name (dial $dial, inventory $addr)"
	out=$(ssh -o BatchMode=yes -o ConnectTimeout=6 "root@$dial" '
		service mjolnir-meshd diag 2>/dev/null | grep -E "build:|node id:|backhaul:" | head -3
		L=$(logread 2>/dev/null | sed "s/\x1b\[[0-9;]*m//g")
		echo "peer /32 claims seen: $(echo "$L" | grep "received peer subnet claim" | grep -o "cidr=10\.254\.[0-9.]*/32" | sort -u | wc -l | tr -d " ")"
		echo "backhaul collisions:  $(echo "$L" | grep -c "collision lost" | tr -d " ")"
		awk "\$2 ~ /:C249\$/ { f = 1 } END { exit !f }" /proc/net/udp6 && echo "endpoint: open" || echo "endpoint: CLOSED"
		echo "babel routes:         $(ip -4 route | grep "dev br-mesh" | grep -c "^10\.42\." | tr -d " ")"
	' 2>/dev/null) || { echo "  UNREACHABLE"; FAIL=1; continue; }
	echo "$out" | sed 's/^/  /'
	# 10.254 is no longer assigned, so identity is the node id, not an address.
	echo "$out" | grep -qi "node id: *$node_id" || {
		echo "  !! a different node answered at $dial — fix the inventory address (fleet-scan.sh)"
		FAIL=1
	}
	echo "$out" | grep -q "endpoint: open" || {
		echo "  !! meshd has not opened UDP 49737: no gossip, no gateway"
		FAIL=1
	}
done 3< "$CONF"

echo
if [ "$FAIL" -eq 0 ]; then
	echo "VALIDATION OK across $FLEET node(s)"
else
	echo "VALIDATION FAILURES above"
	exit 1
fi
