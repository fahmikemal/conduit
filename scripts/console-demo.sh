#!/usr/bin/env bash
# A local conduit with the web console and realistic state, for trying the console and for
# its end-to-end tests (console/e2e). Everything lives in DIR (default: a new temp dir).
#
#   scripts/console-demo.sh [DIR]      build, start, print the URL and accounts
#   scripts/console-demo.sh stop DIR   stop what a previous run started
#
# Ports: proxy 18480 (HTTP) / 18443 (HTTPS), console 18490, backends 18481-18482; 18483 is
# left closed so one backend shows as down. Needs python3, openssl, curl, Bun or Node.
# DIR/oidc.yaml, when present (scripts/oidc-providers.py writes it), adds single sign-on.
set -euo pipefail
root=$(cd "$(dirname "$0")/.." && pwd)

if [ "${1:-}" = stop ]; then
  d=${2:?usage: console-demo.sh stop DIR}
  pids=()
  for f in "$d"/*.pid; do
    [ -e "$f" ] || continue
    pids+=("$(cat "$f")")
  done
  [ ${#pids[@]} -eq 0 ] || kill "${pids[@]}" 2>/dev/null || true
  for _ in $(seq 1 40); do
    alive=0
    for p in "${pids[@]}"; do kill -0 "$p" 2>/dev/null && alive=1; done
    [ $alive -eq 0 ] && break
    sleep 0.25
  done
  rm -f "$d"/*.pid
  echo "stopped"
  exit 0
fi

d=${1:-$(mktemp -d -t conduit-console-demo.XXXXXX)}
mkdir -p "$d"/www "$d"/docs "$d"/certs
d=$(cd "$d" && pwd)

"$root"/scripts/build-console.sh
(cd "$root" && cargo build --features console)

echo ok > "$d"/www/healthz
echo '<h1>docs</h1>' > "$d"/docs/index.html
cert() { # name days hosts...
  local name=$1 days=$2; shift 2
  local san; san=$(printf 'DNS:%s,' "$@"); san=${san%,}
  openssl req -x509 -newkey ec -pkeyopt ec_paramgen_curve:P-256 -nodes -days "$days" \
    -subj "/CN=$1" -addext "subjectAltName=$san" \
    -keyout "$d/certs/$name.key" -out "$d/certs/$name.crt" 2>/dev/null
}
cert wild 212 '*.example.com' example.com
cert registry 9 registry.example.org

cat > "$d"/conduit.yaml <<EOF
server:
  threads: 2
  shutdown_grace: 1s
  pid_file: $d/conduit.pid
  upgrade_sock: $d/upgrade.sock
listen:
  http: ["127.0.0.1:18480"]
  https: ["127.0.0.1:18443"]
admin:
  listen: "127.0.0.1:18490"
  management:
    database: $d/management.db
    console: true
$(cat "$d"/oidc.yaml 2>/dev/null || true)
tls:
  watch_interval: 2s
  certs:
    - { name: wildcard-example, cert: $d/certs/wild.crt, key: $d/certs/wild.key }
    - { name: registry, cert: $d/certs/registry.crt, key: $d/certs/registry.key }
cache:
  max_size: 64m
  max_object_size: 8m
upstreams:
  web:
    backends:
      - http://127.0.0.1:18481
      - { url: "http://127.0.0.1:18483", weight: 2 }
    retries: 1
    passive: { failures: 3, eject: 30s }
    health_check: { type: http, path: /healthz, interval: 5s, timeout: 2s, rise: 1, fall: 1 }
  sessions:
    backends: [http://127.0.0.1:18481, http://127.0.0.1:18482]
    balance: hash
    hash_key: cookie:session_id
  api:
    backends: [http://127.0.0.1:18482]
    health_check: { type: tcp, interval: 10s }
sites:
  - id: app
    hosts: [app.example.com]
    upstream: web
    hsts: "max-age=63072000"
    plugins:
      - block_exploits: {}
      - bots: { seo: log }
      - headers: { response: { set: { X-Frame-Options: SAMEORIGIN } } }
  - id: portal
    hosts: [portal.example.com]
    upstream: web
    cache: { default_ttl: 10m, stale_if_error: 1h }
  - id: shop
    hosts: [shop.example.com, "*.shop.example.com"]
    upstream: sessions
    cache: true
  - id: api
    hosts: [api.example.com]
    upstream: api
    plugins:
      - rate_limit: { requests: 20, per: 1m, block_for: 2m, match: { method: [POST] } }
      - rate_limit: { requests: 5, per: 1s }
  - id: registry
    hosts: [registry.example.org]
    upstream: api
  - id: docs
    hosts: [docs.example.com]
    files: { root: $d/docs }
EOF

bin="$root"/target/debug/conduit
if [ ! -e "$d"/management.db ]; then
  printf 'admin password 1\n' | "$bin" manage -c "$d"/conduit.yaml user add root --role admin --password-stdin
  printf 'viewer password 1\n' | "$bin" manage -c "$d"/conduit.yaml user add bob --role viewer --password-stdin
  "$bin" manage -c "$d"/conduit.yaml token create --name prometheus --role viewer --expires 90d >/dev/null 2>&1
fi

for port in 18481 18482; do
  (cd "$d"/www && exec python3 -m http.server "$port" --bind 127.0.0.1) </dev/null >/dev/null 2>&1 &
  echo $! > "$d/backend-$port.pid"
done
"$bin" run -c "$d"/conduit.yaml </dev/null >> "$d"/conduit.log 2>&1 &
echo $! > "$d"/run.pid
for _ in $(seq 1 80); do
  curl -fso /dev/null http://127.0.0.1:18490/console/ && break
  sleep 0.25
done

# Traffic for half an hour: normal requests, cache hits, blocked exploits, rate limits, bots
# (a training crawler, an SEO crawler, and a "Googlebot" from 127.0.0.1, which is not Google).
(
  end=$((SECONDS + 1800))
  while [ $SECONDS -lt $end ]; do
    for h in app portal shop docs; do curl -s -o /dev/null -H "Host: $h.example.com" http://127.0.0.1:18480/; done
    curl -s -o /dev/null -H "Host: app.example.com" "http://127.0.0.1:18480/?q=%27%20OR%201=1--"
    for _ in 1 2 3 4 5 6 7 8; do curl -s -o /dev/null -H "Host: api.example.com" http://127.0.0.1:18480/; done
    for ua in "Mozilla/5.0 (compatible; GPTBot/1.2; +https://openai.com/gptbot)" \
      "Mozilla/5.0 (compatible; AhrefsBot/7.0; +http://ahrefs.com/robot/)" \
      "Mozilla/5.0 (compatible; Googlebot/2.1; +http://www.google.com/bot.html)"; do
      curl -s -o /dev/null -A "$ua" -H "Host: app.example.com" http://127.0.0.1:18480/
    done
    curl -s -o /dev/null -X POST -H "Host: api.example.com" http://127.0.0.1:18480/login
    sleep 0.2
  done
) </dev/null >/dev/null 2>&1 &
echo $! > "$d"/traffic.pid

cat <<EOF
console:  http://127.0.0.1:18490/console/
accounts: root / "admin password 1" (admin), bob / "viewer password 1" (viewer)
state:    $d
e2e:      cd console && CHROME_PATH=/path/to/chrome CONSOLE_STATE=$d bun run e2e
stop:     scripts/console-demo.sh stop $d
EOF
