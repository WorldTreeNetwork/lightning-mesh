#!/bin/sh
# Candidate selection for mjolnir-apply's health gate (mjolnir-mesh-50m0).
# A legacy 10.254 next hop must not become a ping target.
set -eu

ROOT=$(CDPATH= cd -- "$(dirname "$0")/.." && pwd)
APPLY=$ROOT/files/usr/sbin/mjolnir-apply
FN=$(mktemp)
trap 'rm -f "$FN"' EXIT
sed -n '/^# health-gate-fn$/,/^# \/health-gate-fn$/p' "$APPLY" >"$FN"
# shellcheck disable=SC1090
. "$FN"

fail=0
expect() {
	name=$1
	got=$2
	want=$3
	if [ "$got" = "$want" ]; then
		echo "ok  $name"
	else
		echo "FAIL $name"
		echo "  got:  $(printf '%s' "$got" | tr '\n' ' ')"
		echo "  want: $(printf '%s' "$want" | tr '\n' ' ')"
		fail=1
	fi
}

ip() {
	if [ "$1" = -4 ] && [ "$2" = -o ]; then
		printf '%s\n' "$ADDR"
	elif [ "$1" = -4 ] && [ "$2" = route ]; then
		printf '%s\n' "$ROUTE"
	else
		echo "unexpected ip $*" >&2
		return 1
	fi
}

ADDR='4: br-lan    inet 10.42.166.1/24 brd 10.42.166.255 scope global br-lan
7: br-mesh   inet 10.254.166.226/16 brd 10.254.255.255 scope global br-mesh'
ROUTE='default dev br-mesh onlink
10.42.58.0/24 dev br-mesh onlink
10.42.62.0/24 dev br-mesh onlink
10.42.166.0/24 dev br-lan scope link src 10.42.166.1
10.254.0.0/16 dev br-mesh scope link src 10.254.166.226'
expect outdoor "$(health_candidates | sort | tr '\n' ' ')" "10.42.58.1 10.42.62.1 "

ADDR='4: br-lan    inet 10.42.58.1/24 brd 10.42.58.255 scope global br-lan'
ROUTE='default dev br-mesh onlink
10.42.58.0/24 dev br-lan scope link src 10.42.58.1
10.42.62.0/24 dev br-mesh onlink
10.42.166.0/24 via 10.254.166.226 dev br-mesh onlink'
expect one "$(health_candidates | sort | tr '\n' ' ')" "10.42.166.1 10.42.62.1 "

PROC_NET=$(mktemp -d)
trap 'rm -rf "$FN" "$PROC_NET"' EXIT
H='  sl  local_address                         remote_address                        st'
printf '%s\n 1: 000053FD:1A28 0:0000 07\n' "$H" >"$PROC_NET/udp6"
printf '%s\n 1: 00000000:0035 00000000:C249 07\n' "$H" >"$PROC_NET/udp"
expect endpoint-closed "$(meshd_endpoint_open && echo open || echo closed)" closed
printf ' 2: 13620FD5000097470541F2046955FD85:C249 0:0000 07\n' >>"$PROC_NET/udp6"
expect endpoint-open "$(meshd_endpoint_open && echo open || echo closed)" open

exit "$fail"
