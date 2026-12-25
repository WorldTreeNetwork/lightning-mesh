#!/bin/sh
# Login-type mapping for join-wifi.node.sh. Fields are ubus `iwinfo scan`.
set -eu
ROOT=$(CDPATH= cd -- "$(dirname "$0")/.." && pwd)
JOIN_WIFI_TEST=1
# shellcheck disable=SC1091
. "$ROOT/join-wifi.node.sh"
fail=0
expect() {
	got=$(uci_encryption "$1" "$2" "$3")
	if [ "$got" = "$4" ]; then echo "ok  $1/$2/$3 -> $4"; else echo "FAIL $1/$2/$3: got $got want $4"; fail=1; fi
}
expect false "" "" none
expect true psk "" psk2
expect true sae "" sae
expect true "psk sae" "" sae-mixed
expect true "sae psk" "" sae-mixed
expect true 802.1x "" unsupported
expect true "" open unsupported
expect true owe "" unsupported
exit "$fail"
