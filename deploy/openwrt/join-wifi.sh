#!/usr/bin/env bash
# Put one node on an existing Wi-Fi so the mesh gets internet through it.
#
#   deploy/openwrt/join-wifi.sh --scan root@10.42.61.1
#   deploy/openwrt/join-wifi.sh root@10.42.61.1 'Hotel Guest'
#   deploy/openwrt/join-wifi.sh --off root@10.42.61.1
#
#   --password-file F   read the password from F instead of prompting
#   --saved             use the password the node already has for this network
#   --open              the network has no password
#   --radio R           station radio (default radio0; never the mesh radio)
#   --keep-ap           keep this radio's client AP on, sharing the channel
#   --scan              list networks the radio can hear
#   --off               disconnect and restore the client AP
#
# The change runs detached on the node. It restores the old settings unless
# the new network reaches the internet and the mesh backhaul stays up, so it is
# safe over the mesh. Networks joined before stay saved, disabled. A network
# with a sign-in page is rolled back. The password goes over SSH stdin, never
# on a command line, and is kept in the node's /etc/config/wireless.
#
# This is an operator tool. The durable transaction in
# crates/mjolnir-apply/src/uplink.rs has no command-line caller yet.
set -euo pipefail
DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
# shellcheck source=ssh-cable.sh
source "$DIR/ssh-cable.sh"
fleet_use_cable
R=/tmp/mjolnir-join
MODE=join RADIO=radio0 KEEP_AP=0 PW_FILE="" PW_MODE=prompt POS=()
usage() { sed -n '2,24p' "${BASH_SOURCE[0]}" | sed 's/^# \{0,1\}//' >&2; exit 2; }
while [ $# -gt 0 ]; do
	case "$1" in
		--password-file) PW_FILE="${2:?--password-file needs a file}"; PW_MODE="file"; shift 2 ;;
		--saved)   PW_MODE=saved; shift ;;
		--open)    PW_MODE=open; shift ;;
		--radio)   RADIO="${2:?--radio needs a name}"; shift 2 ;;
		--keep-ap) KEEP_AP=1; shift ;;
		--scan)    MODE=scan; shift ;;
		--off)     MODE=off; shift ;;
		-*)        usage ;;
		*)         POS+=("$1"); shift ;;
	esac
done
case "$RADIO" in ''|*[!A-Za-z0-9_]*) echo "bad radio name: $RADIO" >&2; exit 2 ;; esac
HOST="${POS[0]:-}" SSID="${POS[1]:-}"
[ -n "$HOST" ] || usage
SSH=(ssh -o ConnectTimeout=8)

if [ "$MODE" = scan ]; then
	exec "${SSH[@]}" "$HOST" "JOIN_WIFI_SCAN=$RADIO sh -s" <"$DIR/join-wifi.node.sh"
fi
[ "$MODE" = off ] || [ -n "$SSID" ] || usage

if [ "$MODE" = join ] && [ "$PW_MODE" = prompt ]; then
	[ -t 0 ] || { echo "no terminal: use --password-file, --saved or --open" >&2; exit 2; }
	read -rsp "Password for $SSID: " PW; echo
elif [ "$MODE" = join ] && [ "$PW_MODE" = file ]; then
	PW="$(tr -d '\r\n' <"$PW_FILE")"
fi

"${SSH[@]}" "$HOST" "umask 077; rm -rf $R; mkdir $R; cat >$R/run" <"$DIR/join-wifi.node.sh"
printf '%s' "$SSID" | "${SSH[@]}" "$HOST" "cat >$R/ssid"
"${SSH[@]}" "$HOST" "echo $MODE >$R/mode; echo $RADIO >$R/radio; echo $KEEP_AP >$R/keep_ap"
if [ -n "${PW:-}" ]; then
	printf '%s' "$PW" | "${SSH[@]}" "$HOST" "umask 077; cat >$R/password"
fi
PW=""
"${SSH[@]}" "$HOST" "setsid sh $R/run </dev/null >$R/log 2>&1 &"

echo ">> applying on $HOST (SSH may drop and reconnect)"
RES=""
DEADLINE=$(($(date +%s) + 420))
while [ "$(date +%s)" -lt "$DEADLINE" ]; do
	RES="$(ssh -o BatchMode=yes -o ConnectTimeout=5 "$HOST" "cat $R/result 2>/dev/null" 2>/dev/null || true)"
	[ -n "$RES" ] && break
	sleep 3
done
[ -n "$RES" ] || { echo ">> no result yet. Later: ssh $HOST 'cat $R/result $R/log'" >&2; exit 1; }
echo ">> $RES"
case "$RES" in OK*) ;; *) exit 1 ;; esac
