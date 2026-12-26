#!/usr/bin/env bash
# Offline tests: cable detection (ssh-cable.sh), its ssh wrapper, and the wpad
# package set (pkg-set.sh). Runs on bash 3.2 and Linux.
set -euo pipefail
OW="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
source "$OW/ssh-cable.sh"
source "$OW/pkg-set.sh"
fail=0
expect() {
	if [ "$2" = "$3" ]; then echo "ok  $1"; else echo "FAIL $1: got '$2' want '$3'"; fail=1; fi
}
wifi='en0: flags=8863<UP> mtu 1500
	inet 192.168.1.86 netmask 0xffffff00'
cable='en19: flags=8863<UP> mtu 1500
	inet6 fe80::1%en19 prefixlen 64
	inet 10.42.244.125 netmask 0xffffff00'
expect cable "$(printf '%s\n' "$wifi" "$cable" | fleet_pick_cable en0)" en19
expect no-cable "$(printf '%s\n' "$wifi" | fleet_pick_cable en0)" ""
expect cable-is-default "$(printf '%s\n' "$wifi" "$cable" | fleet_pick_cable en19)" ""
expect wifi-is-mesh-client "$(printf 'en0: x\n\tinet 10.42.61.7 x\n%s\n' "$cable" | fleet_pick_cable en0)" ""
expect two-cables "$(printf '%s\nen20: x\n\tinet 10.42.61.7 x\n' "$cable" | fleet_pick_cable en0)" ""

tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT
wrap() { FLEET_SSH_BIN=echo FLEET_SCP_BIN=echo FLEET_CABLE_IFACE=en19 "$OW/cable-bin/$1" "${@:2}"; }
expect wrap-ssh "$(wrap ssh -n root@10.42.61.1 true)" "-o BindInterface=en19 -n root@10.42.61.1 true"
expect wrap-scp "$(wrap scp -O a root@10.42.61.1:/b)" "-o BindInterface=en19 -O a root@10.42.61.1:/b"
expect wrap-other "$(wrap ssh root@192.168.1.1 true)" "root@192.168.1.1 true"

put() { local v=$1 p; shift; for p in "$@"; do : >"$tmp/$p-2025.08.26~ca266cc2-$v.apk"; done; }
V=2025.08.26~ca266cc2
put r7 $WPAD_SET
put r11 hostapd-common wpad-basic-mbedtls
expect set-ignores-partial "$(wpad_set_version "$tmp")" "$V-r7"
wpad_set_prune "$tmp" >/dev/null
expect prune-keeps-whole "$(ls "$tmp" | tr '\n' ' ')" "hostapd-common-$V-r7.apk wpad-basic-mbedtls-$V-r7.apk wpad-mesh-mbedtls-$V-r7.apk "
put r11 $WPAD_SET
expect set-newest "$(wpad_set_version "$tmp")" "$V-r11"
rm -f "$tmp"/*r7.apk "$tmp"/wpad-mesh*
wpad_set_prune "$tmp" >/dev/null
expect partial-only-kept "$(wpad_set_version "$tmp")/$(ls "$tmp" | wc -l | tr -d ' ')" "/2"
exit "$fail"
