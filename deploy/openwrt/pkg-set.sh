#!/usr/bin/env bash
# wpad-mesh and wpad-basic each pin hostapd-common to their own exact revision.
# A cache with one of them from another revision cannot swap wpad offline, or
# cannot roll the swap back (je3u). Treat the three as one set.
WPAD_SET="hostapd-common wpad-basic-mbedtls wpad-mesh-mbedtls"

# Newest revision for which directory $1 holds all three. Empty when none.
wpad_set_version() {
	local dir="$1" f ver p whole
	for f in "$dir"/hostapd-common-[0-9]*.apk; do
		[ -f "$f" ] || continue
		ver="$(basename "$f" .apk)"
		ver="${ver#hostapd-common-}"
		whole=1
		for p in $WPAD_SET; do
			[ -f "$dir/$p-$ver.apk" ] || whole=0
		done
		[ "$whole" = 0 ] || printf '%s\n' "$ver"
	done | sort -V | tail -n 1
}

# Drop other revisions of the set. With no whole set, keep everything: the
# missing file may still arrive, and "newest of each" is what broke this.
wpad_set_prune() {
	local dir="$1" ver p f
	ver="$(wpad_set_version "$dir")"
	[ -n "$ver" ] || return 0
	for p in $WPAD_SET; do
		for f in "$dir/$p"-[0-9]*.apk; do
			[ -f "$f" ] || continue
			[ "$f" = "$dir/$p-$ver.apk" ] && continue
			echo "   cache drop $(basename "$f")"
			rm -f -- "$f"
		done
	done
}
