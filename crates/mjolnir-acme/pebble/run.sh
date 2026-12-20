#!/usr/bin/env bash
# Prove live issuance against Pebble, Let's Encrypt's test ACME server.
#
# Starts pebble and pebble-challtestsrv on loopback, runs the ignored
# integration tests, and stops them:
#   - mjolnir-acme: new order -> DNS-01 -> finalize -> certificate, then a
#     renewal; and one node from no certificate to installed, then renewed.
#   - mjolnir-hello: that certificate served by the front desk's TLS listener
#     and accepted by a strict client. Run twice: once plain, once with external account
# binding required. Nothing here contacts a public CA or a real DNS provider.
#
# Pebble comes from `go install` at a pinned release tag, so the Go module
# proxy and checksum database vouch for the source. Needs Go and cargo.
#
# Usage: crates/mjolnir-acme/pebble/run.sh            (from anywhere)
#   PEBBLE_HOME    where the two binaries live   (default /tmp/lm-pebble)
#   PEBBLE_KEEP_LOGS=1 keeps the server logs for inspection
#   CARGO_TARGET_DIR is honoured (this repo's target/ is often root-owned).
set -euo pipefail

PEBBLE_VERSION="v2.8.0"   # released 2025-06-05
PEBBLE_MODULE="github.com/letsencrypt/pebble/v2"
PEBBLE_HOME="${PEBBLE_HOME:-/tmp/lm-pebble}"
ACME_PORT="${PEBBLE_ACME_PORT:-14000}"
MGMT_PORT="${PEBBLE_MGMT_PORT:-15000}"
DNS_PORT="${PEBBLE_DNS_PORT:-8053}"
CHALL_MGMT_PORT="${PEBBLE_CHALL_MGMT_PORT:-8055}"

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../../.." && pwd)"
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-/tmp/lm-target}"

if [ ! -x "${PEBBLE_HOME}/bin/pebble" ] || [ ! -x "${PEBBLE_HOME}/bin/pebble-challtestsrv" ]; then
	echo ">> installing pebble ${PEBBLE_VERSION} into ${PEBBLE_HOME}/bin"
	mkdir -p "${PEBBLE_HOME}/bin"
	(cd "${PEBBLE_HOME}" && GOBIN="${PEBBLE_HOME}/bin" GOFLAGS=-mod=mod go install \
		"${PEBBLE_MODULE}/cmd/pebble@${PEBBLE_VERSION}" \
		"${PEBBLE_MODULE}/cmd/pebble-challtestsrv@${PEBBLE_VERSION}")
fi
# Pebble's own HTTPS certificate and the test root that signed it ship in the
# module source.
CERTS="$(go env GOMODCACHE)/${PEBBLE_MODULE}@${PEBBLE_VERSION}/test/certs"
[ -f "${CERTS}/pebble.minica.pem" ] || { echo "pebble test certs not found in ${CERTS}" >&2; exit 1; }

WORK="$(mktemp -d "${TMPDIR:-/tmp}/lm-pebble-run.XXXXXX")"
PIDS=()
stop() {
	for pid in "${PIDS[@]:-}"; do [ -n "${pid}" ] && kill "${pid}" 2>/dev/null || true; done
	wait 2>/dev/null || true
	PIDS=()
}
trap 'stop; [ "${PEBBLE_KEEP_LOGS:-0}" = 1 ] && echo "logs kept in ${WORK}" || rm -rf "${WORK}"' EXIT

# One pass. $1 = label, $2 = "true" to require external account binding.
pass() {
	local label="$1" eab="$2"
	# The MAC key below is a throwaway for this local server only.
	local eab_kid="kid-local" eab_key="zWNDZM6eQGHWpSRTPal5eIUYFTu7EajVIoguysqZ9wG44nMEtx3MUAsUDkMTQ12W"
	cat > "${WORK}/pebble.json" <<JSON
{
  "pebble": {
    "listenAddress": "127.0.0.1:${ACME_PORT}",
    "managementListenAddress": "127.0.0.1:${MGMT_PORT}",
    "certificate": "${CERTS}/localhost/cert.pem",
    "privateKey": "${CERTS}/localhost/key.pem",
    "httpPort": 5002,
    "tlsPort": 5001,
    "ocspResponderURL": "",
    "externalAccountBindingRequired": ${eab},
    "externalAccountMACKeys": { "${eab_kid}": "${eab_key}" },
    "retryAfter": { "authz": 1, "order": 1 },
    "profiles": {
      "classic": { "description": "90-day profile", "validityPeriod": 7776000 },
      "shortlived": { "description": "6-day profile", "validityPeriod": 518400 }
    }
  }
}
JSON
	echo ">> [${label}] starting pebble-challtestsrv (DNS :${DNS_PORT}, management :${CHALL_MGMT_PORT})"
	"${PEBBLE_HOME}/bin/pebble-challtestsrv" \
		-dns01 "127.0.0.1:${DNS_PORT}" -management "127.0.0.1:${CHALL_MGMT_PORT}" \
		-http01 "" -https01 "" -tlsalpn01 "" -doh "" > "${WORK}/challtestsrv-${label}.log" 2>&1 &
	PIDS+=("$!")
	echo ">> [${label}] starting pebble ${PEBBLE_VERSION} (ACME :${ACME_PORT}, EAB required: ${eab})"
	# NONCEREJECT: refuse 20% of good nonces, so badNonce retry is exercised.
	# AUTHZREUSE=0: a renewal gets a fresh authorization to validate.
	PEBBLE_WFE_NONCEREJECT=20 PEBBLE_AUTHZREUSE=0 PEBBLE_VA_NOSLEEP=1 \
		"${PEBBLE_HOME}/bin/pebble" -config "${WORK}/pebble.json" \
		-dnsserver "127.0.0.1:${DNS_PORT}" > "${WORK}/pebble-${label}.log" 2>&1 &
	PIDS+=("$!")
	local tries=0
	until curl -fsS --cacert "${CERTS}/pebble.minica.pem" "https://localhost:${ACME_PORT}/dir" >/dev/null 2>&1; do
		tries=$((tries + 1))
		[ "${tries}" -lt 50 ] || { echo "pebble did not start; log:" >&2; cat "${WORK}/pebble-${label}.log" >&2; exit 1; }
		sleep 0.2
	done

	local status=0
	(
		cd "${REPO_ROOT}"
		export PEBBLE_DIRECTORY_URL="https://localhost:${ACME_PORT}/dir"
		export PEBBLE_ROOT_PEM="${CERTS}/pebble.minica.pem"
		export PEBBLE_CHALLTESTSRV_URL="http://127.0.0.1:${CHALL_MGMT_PORT}"
		if [ "${eab}" = true ]; then export PEBBLE_EAB_KID="${eab_kid}" PEBBLE_EAB_KEY="${eab_key}"; fi
		cargo test -p mjolnir-acme --test pebble -- --ignored --nocapture
		# The issuing root Pebble generated for this run, for a strict client.
		curl -fsS --cacert "${CERTS}/pebble.minica.pem" \
			"https://localhost:${MGMT_PORT}/roots/0" -o "${WORK}/issuer-root.pem"
		export PEBBLE_ISSUER_ROOT_PEM="${WORK}/issuer-root.pem"
		cargo test -p mjolnir-hello -- --ignored --nocapture tls_pebble
	) || status=$?
	echo ">> [${label}] pebble log: $(grep -c 'Issued certificate' "${WORK}/pebble-${label}.log" || true) certificates issued," \
		"$(grep -ci 'replac' "${WORK}/pebble-${label}.log" || true) lines mentioning replacement"
	if [ "${status}" -ne 0 ]; then
		echo "---- pebble log (tail) ----" >&2; tail -40 "${WORK}/pebble-${label}.log" >&2
	fi
	stop
	return "${status}"
}

pass plain false
pass eab true
echo ">> pebble: both passes succeeded"
