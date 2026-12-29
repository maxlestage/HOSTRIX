#!/usr/bin/env bash
# A certificate for an address (HOSTRIX_DOMAIN=ip), asked of Pebble: the ACME
# authority Let's Encrypt tests its clients with, run on this machine.
#
# Needs Go, which builds Pebble unless PEBBLE says where it is.
set -euo pipefail
cd "$(dirname "$0")/.."
work=$(mktemp -d)
authority=
trap '[ -z "$authority" ] || kill "$authority" 2>/dev/null || true; rm -rf "$work"' EXIT
if [ -z "${PEBBLE:-}" ]; then
  GOBIN="$work" go install github.com/letsencrypt/pebble/v2/cmd/pebble@v2.10.3
  PEBBLE="$work/pebble"
fi

# The authority of its own HTTPS, that the test trusts.
openssl req -x509 -newkey ec -pkeyopt ec_paramgen_curve:P-256 -nodes -days 2 \
  -subj "/CN=the trial" -keyout "$work/ca.key" -out "$work/ca.pem" 2>/dev/null
openssl req -newkey ec -pkeyopt ec_paramgen_curve:P-256 -nodes \
  -subj /CN=localhost -keyout "$work/key.pem" -out "$work/asked.pem" 2>/dev/null
printf 'subjectAltName=DNS:localhost\nbasicConstraints=CA:FALSE\n' > "$work/extensions"
openssl x509 -req -in "$work/asked.pem" -CA "$work/ca.pem" -CAkey "$work/ca.key" -days 2 \
  -extfile "$work/extensions" -out "$work/cert.pem" 2>/dev/null

cat > "$work/pebble.json" <<JSON
{ "pebble": {
  "listenAddress": "127.0.0.1:14000", "managementListenAddress": "127.0.0.1:15000",
  "certificate": "$work/cert.pem", "privateKey": "$work/key.pem",
  "httpPort": 5002, "tlsPort": 5001, "ocspResponderURL": "",
  "externalAccountBindingRequired": false, "retryAfter": { "authz": 1, "order": 1 },
  "profiles": {
    "default": { "description": "90 days", "validityPeriod": 7776000 },
    "shortlived": { "description": "160 hours", "validityPeriod": 576000 }
  }
} }
JSON
# A few requests are refused, as the real one does: they must be asked again.
PEBBLE_VA_NOSLEEP=1 "$PEBBLE" -config "$work/pebble.json" > "$work/log" 2>&1 &
authority=$!
for _ in $(seq 1 50); do
  curl --noproxy '*' -fsS --cacert "$work/ca.pem" https://localhost:14000/dir > /dev/null 2>&1 && break
  sleep 0.2
done
HOSTRIX_TEST_ACME=https://localhost:14000/dir SSL_CERT_FILE="$work/ca.pem" NO_PROXY=localhost \
  cargo test -q -p hostrix-ssl --test pebble -- --ignored || { tail -n 40 "$work/log" >&2; exit 1; }
echo "a certificate for an address: given, and kept"
