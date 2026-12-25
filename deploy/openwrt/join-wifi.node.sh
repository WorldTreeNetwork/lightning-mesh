#!/bin/sh
# Runs ON the node, detached, pushed there by join-wifi.sh. Not for direct use.
# Reads $D/{mode,ssid,radio,keep_ap,password}; writes $D/result.
# shellcheck shell=busybox
# wireless, network and firewall go back as they were unless internet through
# the new network and the mesh backhaul both hold.
D="${JOIN_DIR:-/tmp/mjolnir-join}"
B=/root/mjolnir-join-backup

# join-wifi-fn
# $1: encryption.enabled, $2: authentication list, $3: wep list -> UCI encryption.
uci_encryption() {
	[ "$1" = true ] || { echo none; return; }
	[ -z "$3" ] || { echo unsupported; return; }
	case " $2 " in
		*802.1*|*eap*) echo unsupported ;;
		*" sae "*) case " $2 " in *" psk "*) echo sae-mixed ;; *) echo sae ;; esac ;;
		*" psk "*) echo psk2 ;;
		*) echo unsupported ;;
	esac
}
# /join-wifi-fn
[ "${JOIN_WIFI_TEST:-0}" = 1 ] && return 0

# ubus takes the radio name whether its interface is an AP, a station, or
# absent. The iwinfo command needs a live interface name.
# One line per network: "<signal> <channel> <encryption> <ssid>".
scan_radio() {
	local j n ssid
	j=$(ubus call iwinfo scan "{\"device\":\"$1\"}" 2>/dev/null) || return 1
	n=0
	while :; do
		SIG=$(jsonfilter -s "$j" -e "@.results[$n].signal")
		CH=$(jsonfilter -s "$j" -e "@.results[$n].channel")
		[ -n "${CH:-}" ] || break
		ssid=$(jsonfilter -s "$j" -e "@.results[$n].ssid")
		EN=$(jsonfilter -s "$j" -e "@.results[$n].encryption.enabled")
		[ -z "$ssid" ] || printf '%s %s %s %s\n' "$SIG" "$CH" "$(uci_encryption "$EN" \
			"$(jsonfilter -s "$j" -e "@.results[$n].encryption.authentication[*]" | tr '\n' ' ' | sed 's/ $//')" \
			"$(jsonfilter -s "$j" -e "@.results[$n].encryption.wep[*]")")" "$ssid"
		n=$((n + 1))
	done
}
if [ -n "${JOIN_WIFI_SCAN:-}" ]; then
	echo "signal channel login network"
	scan_radio "$JOIN_WIFI_SCAN" | sort -rn
	exit 0
fi

log() { echo "$(cut -d' ' -f1 /proc/uptime) $*"; }
finish() { rm -f "$D/password"; echo "$1" >"$D/result"; log "$1"; exit "${2:-0}"; }
refuse() { finish "FAILED: $1. Nothing was changed." 1; }
ifaces() { uci -q show wireless | sed -n 's/^wireless\.\([^.]*\)=wifi-iface$/\1/p'; }
opt() { uci -q get "wireless.$1.$2"; }
mesh_peers() {
	for i in $(iw dev | awk '$1=="Interface"{i=$2} $1=="type"&&$2=="mesh"{print i}'); do
		iw dev "$i" station dump
	done | grep -c ESTAB
}
wwan() { ifstatus wwan 2>/dev/null | jsonfilter -e "$1" 2>/dev/null; }

umask 077
rm -f "$D/result"
MODE=$(cat "$D/mode"); SSID=$(cat "$D/ssid"); RADIO=$(cat "$D/radio"); KEEP_AP=$(cat "$D/keep_ap")
for c in wireless network firewall; do
	[ -z "$(uci -q changes $c)" ] || refuse "uncommitted $c changes are pending on this node"
done
[ "$(uci -q get "wireless.$RADIO")" = wifi-device ] || refuse "no radio named $RADIO"
for s in $(ifaces); do
	[ "$(opt "$s" device)" = "$RADIO" ] && [ "$(opt "$s" mode)" = mesh ] && [ "$(opt "$s" disabled)" != 1 ] \
		&& refuse "$RADIO carries the mesh backhaul"
done

SECTION=""
if [ "$MODE" = join ]; then
	for s in $(ifaces); do
		if [ "$(opt "$s" mode)" = ap ] && [ "$(opt "$s" ssid)" = "$SSID" ]; then
			refuse "$SSID is this mesh's own network"
		fi
		[ "$(opt "$s" mode)" = sta ] && [ "$(opt "$s" ssid)" = "$SSID" ] && SECTION=$s
	done
	PICK=""
	for i in 1 2 3; do
		# Strongest first; the SSID is everything after the third field.
		PICK=$(scan_radio "$RADIO" | sort -rn | while read -r _sig ch enc name; do
			[ "$name" = "$SSID" ] && { echo "$ch $enc"; break; }
		done)
		[ -n "$PICK" ] && break
		sleep 3
	done
	[ -n "$PICK" ] || refuse "$RADIO cannot hear $SSID"
	CHANNEL=${PICK%% *}; ENC=${PICK#* }
	[ "$ENC" = unsupported ] && refuse "$SSID uses a login type this script does not support"
	KEY=""
	[ -f "$D/password" ] && KEY=$(cat "$D/password")
	if [ "$ENC" != none ]; then
		[ -n "$KEY" ] || { [ -n "$SECTION" ] && KEY=$(opt "$SECTION" key); }
		[ -n "$KEY" ] || refuse "$SSID needs a password and none is saved"
		[ "${#KEY}" -ge 8 ] && [ "${#KEY}" -le 64 ] || refuse "the password must be 8 to 64 characters"
	fi
fi

PEERS=$(mesh_peers)
rm -rf "$B"; mkdir -p "$B"
for c in wireless network firewall; do cp -p "/etc/config/$c" "$B/$c"; done

# One station at a time. Other saved networks stay, disabled.
for s in $(ifaces); do
	[ "$(opt "$s" mode)" = sta ] && uci set "wireless.$s.disabled=1"
done
if [ "$MODE" = join ]; then
	if [ -z "$SECTION" ]; then
		SECTION="uplink_$(printf '%s' "$SSID" | md5sum | cut -c1-8)"
		uci set "wireless.$SECTION=wifi-iface"
	fi
	uci set "wireless.$SECTION.device=$RADIO"
	uci set "wireless.$SECTION.mode=sta"
	uci set "wireless.$SECTION.network=wwan"
	uci set "wireless.$SECTION.ssid=$SSID"
	uci set "wireless.$SECTION.encryption=$ENC"
	uci set "wireless.$SECTION.disabled=0"
	if [ "$ENC" = none ]; then uci -q delete "wireless.$SECTION.key"; else uci set "wireless.$SECTION.key=$KEY"; fi
	KEY=""
	# A radio has one channel, so it must be the upstream's.
	uci set "wireless.$RADIO.channel=$CHANNEL"
	if [ "$KEEP_AP" != 1 ]; then
		for s in $(ifaces); do
			if [ "$(opt "$s" device)" = "$RADIO" ] && [ "$(opt "$s" mode)" = ap ] && [ "$(opt "$s" disabled)" != 1 ]; then
				uci set "wireless.$s.disabled=1"
				uci set "wireless.$s.mjolnir_join_off=1"
			fi
		done
	fi
	if [ "$(uci -q get network.wwan)" != interface ]; then
		uci set network.wwan=interface
		uci set network.wwan.proto=dhcp
		uci set network.wwan.metric=20
	fi
	z=0; wan=""
	while uci -q get "firewall.@zone[$z]" >/dev/null; do
		[ "$(uci -q get "firewall.@zone[$z].name")" = wan ] && wan=$z
		z=$((z + 1))
	done
	if [ -z "$wan" ]; then
		for c in wireless network firewall; do uci -q revert $c; done
		refuse "no wan firewall zone"
	fi
	case " $(uci -q get "firewall.@zone[$wan].network") " in
		*" wwan "*) ;;
		*) uci add_list "firewall.@zone[$wan].network=wwan" ;;
	esac
else
	for s in $(ifaces); do
		if [ "$(opt "$s" mjolnir_join_off)" = 1 ]; then
			uci set "wireless.$s.disabled=0"
			uci -q delete "wireless.$s.mjolnir_join_off"
		fi
	done
fi
reload() {
	/etc/init.d/network reload
	/etc/init.d/firewall reload >/dev/null 2>&1
	wifi reload
}
for c in wireless network firewall; do uci commit $c; done
log "applying mode=$MODE radio=$RADIO channel=${CHANNEL:-} encryption=${ENC:-} mesh_peers=$PEERS"
reload

ok=0; i=0; why="no address from $SSID (wrong password?)"
while [ "$i" -lt 30 ]; do
	i=$((i + 1)); sleep 4
	good=1
	[ "$PEERS" -gt 0 ] && [ "$(mesh_peers)" -eq 0 ] && { good=0; why="the mesh backhaul dropped"; }
	if [ "$MODE" = join ]; then
		dev=$(wwan '@.l3_device'); addr=$(wwan '@["ipv4-address"][0].address')
		case "$addr" in
			'') good=0 ;;
			10.42.*) why="$SSID is another mesh node, not an upstream"; break ;;
			*)
				# A captive portal hands out a lease and answers HTTP, but
				# not with this body. HTTP because the clock may be weeks off.
				if ! ping -c1 -W3 -I "$dev" 1.1.1.1 >/dev/null 2>&1 \
					|| [ "$(wget -q -T 8 -O - http://detectportal.firefox.com/success.txt 2>/dev/null)" != success ]; then
					good=0; why="joined $SSID but there is no internet (sign-in page?)"
				fi
				;;
		esac
	fi
	log "try=$i addr=${addr:-} good=$good"
	if [ "$good" = 1 ]; then ok=$((ok + 1)); else ok=0; fi
	if [ "$ok" -ge 3 ]; then
		rm -rf "$B"
		[ "$MODE" = join ] && finish "OK: joined $SSID on $RADIO channel $CHANNEL, address $addr"
		finish "OK: uplink off, client Wi-Fi restored"
	fi
done
for c in wireless network firewall; do cp -p "$B/$c" "/etc/config/$c"; done
rm -rf "$B"
reload
finish "ROLLED_BACK: $why. The previous Wi-Fi settings are back." 1
