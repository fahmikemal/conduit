#!/usr/bin/env bash
# Soak test, run on the test host by deploy.sh. conduit serves mixed traffic for SOAK_HOURS
# while backends flap, the config reloads, the certificate and the access log rotate, and
# the binary upgrades itself in place. Everything listens on 127.0.0.1.
#
# Load (≈950 req/s plus WebSocket and gRPC), each oha stream in 5-minute windows:
#   h1     GET  /small  HTTP/1.1 keep-alive   250/s
#   big    GET  /big    256 KiB, gzip          20/s
#   post   POST /post   4 KiB body             50/s
#   tls    GET  /small  HTTPS keep-alive      150/s
#   h2     GET  /small  HTTP/2, 8 streams     150/s
#   churn  GET  /small  HTTPS, new TLS connection per request 30/s
#   h2c    GET  /small  native cleartext HTTP/2 upstream   150/s
#   h2tls  GET  /small  TLS ALPN HTTP/2 upstream           150/s
#   grpc.py validates bidirectional framed echoes and status trailers on both H2 upstreams.
#   ws.py  40 long-lived WebSockets (half over TLS) echoing every second, plus a short-lived
#          one every 0.5 s.
#   manage.py poll  a console tab: /status every 5 s with ETag, summary and configuration every
#          10 s, revisions, audit and session every minute, the console page every 5 min.
# Management is on (SQLite in $RUN, console, an admin account and token). Every configuration
# change of the run goes through it, rotating file edit + SIGHUP, API patch + apply, CLI
# `config edit` and API rollback; each change waits for its operation to be active.
# Events: configuration change every 5 min, backend :9002 refused for 30 s every 10 min, access log rotated
# every 30 min, certificate rotated every hour, graceful upgrades at SOAK_UPGRADE_AT hours
# (default 2 and 6, so the last process runs 18 hours). Flaps fall in the middle of every
# other oha window and upgrades in the middle of one in between, so report.py can tell which
# disruptions overlap each failure window; correlation is not causal proof.
# Samples every 30 s: RSS, fds, threads, CPU, connections, conduit metrics. Access log lines
# with an error or a 4xx/5xx status are kept in access-errors.log. Results in $OUT;
# report.py summarizes them.
set -uo pipefail
cd "$(dirname "$0")"
HERE=$PWD
HOURS=${SOAK_HOURS:-24}
# Divides every event interval and the oha window, for a quick smoke run of the harness.
SCALE=${SOAK_SCALE:-1}
UPGRADE_AT=${SOAK_UPGRADE_AT:-2 6}
OUT=${OUT:-$HERE/out}
RUN=$HERE/run
BIN=$HERE/conduit
OHA=$HERE/oha
CFG=$RUN/conduit.yaml
every() { echo $(($1 / SCALE > 5 ? $1 / SCALE : 5)); }
WINDOW=$(every 300)
# Revisions that keep their YAML: the default 200, fewer in a scaled smoke so retention runs.
RETENTION=$((200 / SCALE > 10 ? 200 / SCALE : 10))
export RUN OUT BIN CFG
START=$(date +%s)
END=$((START + ${SOAK_SECONDS:-$((HOURS * 3600))}))
mkdir -p "$OUT/oha" "$RUN/www" "$RUN/nginx"
event() { echo "$(date +%s) $*" >>"$OUT/events.log"; }

# Own only these fixture processes and the dedicated nftables table. Cleanup runs on
# failed preflight as well as normal completion, so an aborted run cannot poison the next.
NGINX_PID= WS_SERVER= GRPC_SERVER= PLUGINS_SERVER= LOAD=
cleanup() {
    local pid
    [ -n "$LOAD" ] && kill $LOAD 2>/dev/null || true
    if [ -r "$RUN/conduit.pid" ]; then
        pid=$(cat "$RUN/conduit.pid")
        if [ "$(readlink "/proc/$pid/exe" 2>/dev/null)" = "$BIN" ]; then
            kill -TERM "$pid" 2>/dev/null || true
            for _ in $(seq 450); do
                [ -d "/proc/$pid" ] || break
                sleep 0.1
            done
            if [ -d "/proc/$pid" ]; then
                event "abort proxy shutdown deadline exceeded"
                kill -KILL "$pid" 2>/dev/null || true
            fi
        fi
    fi
    if [ -n "$PLUGINS_SERVER" ]; then
        kill -TERM "$PLUGINS_SERVER" 2>/dev/null || true
        for _ in $(seq 50); do
            kill -0 "$PLUGINS_SERVER" 2>/dev/null || break
            sleep 0.1
        done
    fi
    for pid in "$NGINX_PID" "$WS_SERVER" "$GRPC_SERVER"; do
        [ -n "$pid" ] && kill -TERM "$pid" 2>/dev/null || true
    done
    sudo -n nft delete table inet soak 2>/dev/null || true
}
trap cleanup EXIT

cert() {
    openssl req -x509 -newkey ec -pkeyopt ec_paramgen_curve:P-256 -nodes -days 30 \
        -subj /CN=soak.test -addext "subjectAltName=DNS:soak.test,DNS:*.soak.test" \
        -keyout "$RUN/new.key" -out "$RUN/new.crt" 2>/dev/null
    # certbot order: key first, then the certificate.
    mv "$RUN/new.key" "$RUN/soak.key"
    mv "$RUN/new.crt" "$RUN/soak.crt"
}
cert
head -c 196608 /dev/urandom | base64 -w 100 >"$RUN/www/big"
head -c 4096 /dev/zero | tr '\0' 'x' >"$RUN/post.body"

cat >"$RUN/nginx.conf" <<NGINX
worker_processes 1;
daemon off;
pid $RUN/nginx.pid;
error_log $RUN/nginx-error.log warn;
events { worker_connections 4096; }
http {
    access_log off;
    default_type text/plain;
    client_body_temp_path $RUN/nginx/body;
    proxy_temp_path $RUN/nginx/proxy;
    fastcgi_temp_path $RUN/nginx/fastcgi;
    uwsgi_temp_path $RUN/nginx/uwsgi;
    scgi_temp_path $RUN/nginx/scgi;
    server {
        listen 127.0.0.1:9001;
        listen 127.0.0.1:9002;
        location = /small { return 200 "ok\n"; }
        location = /health { return 200; }
        location = /big { root $RUN/www; }
        location = /post { client_max_body_size 1m; return 200 "posted\n"; }
        location /sec { client_max_body_size 1m; return 200 "ok\n"; }
    }
    # Both origins require actual HTTP/2 on the wire; /protocol exposes the observed
    # protocol to the independent probe, not a label assigned by the proxy.
    server {
        listen 127.0.0.1:9003;
        http2 on;
        location = /health { return 200; }
        location / { return 200 "\$server_protocol\n"; }
    }
    server {
        listen 127.0.0.1:9443 ssl;
        http2 on;
        ssl_certificate $RUN/soak.crt;
        ssl_certificate_key $RUN/soak.key;
        location = /health { return 200; }
        location / { return 200 "\$server_protocol\n"; }
    }
}
NGINX

cat >"$RUN/crowdsec.key" <<'EOF'
soak-bouncer-key
EOF
cat >"$RUN/crowdsec-admin.yaml" <<'EOF'
login: soak-admin
password: soak-admin-pass
EOF
cat >"$RUN/whitelist.yaml" <<'EOF'
name: soak-whitelist
description: Soak test allowlist
whitelist:
  reason: soak test
  ip:
    - 198.51.100.1
  cidr: []
EOF

cat >"$CFG" <<YAML
server:
  threads: 2
  shutdown_grace: 10s
  pid_file: $RUN/conduit.pid
  upgrade_sock: $RUN/upgrade.sock
  error_log: $OUT/conduit-stderr.log
listen:
  http: ["127.0.0.1:8080"]
  https: ["127.0.0.1:8443"]
admin:
  listen: "127.0.0.1:9180"
  management:
    database: $RUN/management.db
    console: true
    revision_retention: $RETENTION
access_log:
  path: $RUN/access.log
defaults:
  upstream_idle_timeout: 2s
real_ip:
  header: X-Real-IP
  trusted: [127.0.0.1/32]
  recursive: true
crowdsec:
  lapi_url: http://127.0.0.1:9190
  api_key_file: $RUN/crowdsec.key
  admin_credentials_file: $RUN/crowdsec-admin.yaml
  whitelist_file: $RUN/whitelist.yaml
  update_interval: 1s
  drop_connections: false
  appsec:
    url: http://127.0.0.1:9191
    timeout: 1s
    failure_action: block
tls:
  watch_interval: 5s
  certs:
    - { name: soak, cert: $RUN/soak.crt, key: $RUN/soak.key }
upstreams:
  web:
    backends: [http://127.0.0.1:9001, http://127.0.0.1:9002]
    retries: 1
    health_check: { path: /health, interval: 2s, timeout: 1s, rise: 2, fall: 2 }
    passive: { failures: 3, eject: 10s }
  h2c:
    backends: [h2c://127.0.0.1:9003]
    http2_max_streams: 32
    health_check: { path: /health, interval: 2s, timeout: 1s }
  h2tls:
    backends: [https://127.0.0.1:9443]
    verify_tls: false
    http_version: "2"
    http2_max_streams: 32
    health_check: { path: /health, interval: 2s, timeout: 1s }
  grpc:
    backends: [h2c://127.0.0.1:9101]
    http2_max_streams: 32
    health_check: { path: /health, interval: 2s, timeout: 1s }
  grpctls:
    backends: [https://127.0.0.1:9102]
    verify_tls: false
    http_version: "2"
    http2_max_streams: 32
    health_check: { path: /health, interval: 2s, timeout: 1s }
sites:
  - id: web
    hosts: [soak.test]
    upstream: web
    plugins:
      - crowdsec:
      - bots:
          ai_training: block
          ai_assistants: allow
          search_engines: allow
          seo: allow
          scripts: allow
          no_user_agent: allow
          verify_search_engines: false
      - block_exploits:
          mode: block
      - rate_limit:
          requests: 5000
          per: 1s
          mode: log
  - id: sec
    hosts: [sec.soak.test]
    upstream: web
    plugins:
      - crowdsec: { appsec: true }
      - bots:
          ai_training: block
          ai_assistants: allow
          search_engines: allow
          seo: log
          scripts: block
          no_user_agent: block
          verify_search_engines: true
      - rate_limit:
          requests: 4
          per: 2s
          key: client_ip
          block_for: 4s
          match: { path: { prefix: /sec/rl } }
      - block_exploits:
          mode: block
  - id: sec-log
    hosts: [sec-log.soak.test]
    upstream: web
    plugins:
      - rate_limit:
          requests: 3
          per: 2s
          key: client_ip
          mode: log
          match: { path: { prefix: /sec/rl-log } }
      - block_exploits:
          mode: log
  - id: ws
    hosts: [ws.soak.test]
    upstream: http://127.0.0.1:9100
    upgrade_idle_timeout: 120s
  - { id: h2c, hosts: [h2c.soak.test], upstream: h2c }
  - { id: h2tls, hosts: [h2tls.soak.test], upstream: h2tls }
  - { id: grpc, hosts: [grpc.soak.test], upstream: grpc }
  - { id: grpctls, hosts: [grpctls.soak.test], upstream: grpctls }
YAML

python3 -c 'import sys; sys.path.insert(0, "python"); import h2, hpack, hyperframe' || exit 1
nginx -t -c "$RUN/nginx.conf" -p "$RUN/nginx" || exit 1
"$BIN" check -c "$CFG" || exit 1
# The administrator the poller signs in as, and the token changes are made with; both stay in
# $RUN, owner-only.
(
    umask 077
    head -c 24 /dev/urandom | base64 >"$RUN/admin.pass"
    "$BIN" manage -c "$CFG" user add soak --role admin --password-stdin <"$RUN/admin.pass" &&
        "$BIN" manage -c "$CFG" token create --name soak --role admin >"$RUN/admin.token"
) >>"$OUT/manage-setup.log" 2>&1 || { echo "management setup failed" >&2; exit 1; }
AUTH="Authorization: Bearer $(cat "$RUN/admin.token")"

sudo -n nft delete table inet soak 2>/dev/null
sudo -n nft add table inet soak
sudo -n nft add chain inet soak input '{ type filter hook input priority 0; }'

nginx -c "$RUN/nginx.conf" -p "$RUN/nginx" 2>>"$OUT/nginx.log" &
NGINX_PID=$!
python3 -I "$HERE/ws.py" server 9100 2>>"$OUT/ws-server.log" &
WS_SERVER=$!
python3 "$HERE/grpc.py" server --cert "$RUN/soak.crt" --key "$RUN/soak.key" \
    --stats "$OUT/grpc-origin.json" 2>>"$OUT/grpc-origin-errors.log" &
GRPC_SERVER=$!
python3 -I "$HERE/plugins.py" server --lapi-port 9190 --appsec-port 9191 \
    --stats "$OUT/crowdsec-mock.json" 2>>"$OUT/plugins-server.log" &
PLUGINS_SERVER=$!
# Wait for all fixture origins, including the Python H2 listeners and CrowdSec mock.
python3 - <<'READY' || exit 1
import socket, time
for port in (9001, 9002, 9003, 9443, 9100, 9101, 9102, 9190, 9191):
    for attempt in range(100):
        try:
            with socket.create_connection(('127.0.0.1', port), timeout=.1):
                break
        except OSError:
            time.sleep(.1)
    else:
        raise SystemExit(f'origin on {port} did not start')
READY
# As deploy/conduit.service runs it: daemonized, returning once the child is ready.
"$BIN" run -d -c "$CFG" || { event "conduit did not start"; exit 1; }
event "start target_seconds=$((END - START)) pid=$(cat "$RUN/conduit.pid") hours=$HOURS upgrade_at=${UPGRADE_AT// /,} retention=$RETENTION sha256=$(sha256sum "$BIN" | cut -c1-16)"

for _ in $(seq 100); do
    curl -sf --max-time 1 http://127.0.0.1:9180/healthz >/dev/null && break
    sleep 0.1
done
for _ in $(seq 100); do
    curl -sf --max-time 2 -H "$AUTH" http://127.0.0.1:9180/status |
        python3 -c 'import json,sys; sys.exit(0 if json.load(sys.stdin).get("crowdsec",{}).get("last_pull") else 1)' && break
    sleep 0.1
done
for site in h2c h2tls; do
    body=$(curl -sf --max-time 5 -H "Host: $site.soak.test" http://127.0.0.1:8080/protocol) || exit 1
    [ "$body" = "HTTP/2.0" ] || { event "abort $site protocol preflight: $body"; exit 1; }
done

stream() { # name, oha arguments...
    local name=$1
    shift
    while [ "$(date +%s)" -lt $((END - 30)) ]; do
        local left=$((END - $(date +%s)))
        local dur=$((left < WINDOW ? left : WINDOW))
        "$OHA" --no-tui --output-format json -w -z "${dur}s" "$@" \
            >"$OUT/oha/$name-$(date +%s).json" 2>>"$OUT/oha-stderr.log"
    done
}
C="--connect-to soak.test:8080:127.0.0.1:8080 --connect-to soak.test:8443:127.0.0.1:8443"
stream h1 $C -q 250 -c 16 http://soak.test:8080/small &
stream big $C -q 20 -c 4 -H "Accept-Encoding: gzip" http://soak.test:8080/big &
stream post $C -q 50 -c 4 -m POST -D "$RUN/post.body" http://soak.test:8080/post &
stream tls $C -q 150 -c 8 --insecure https://soak.test:8443/small &
stream h2 $C -q 150 -c 2 -p 8 --http2 --insecure https://soak.test:8443/small &
stream churn $C -q 30 -c 4 --disable-keepalive --insecure https://soak.test:8443/small &
stream h2c -q 150 -c 16 -H 'Host: h2c.soak.test' http://127.0.0.1:8080/ &
stream h2tls -q 150 -c 16 -H 'Host: h2tls.soak.test' http://127.0.0.1:8080/ &
python3 -I "$HERE/ws.py" client 8080 8443 "$END" "$OUT/ws.csv" "$OUT/ws-events.log" \
    2>>"$OUT/ws-client.log" &
python3 "$HERE/grpc.py" client --until "$END" --stats "$OUT/grpc.json" \
    --events "$OUT/grpc-events.log" 2>>"$OUT/grpc-client.log" &
python3 -I "$HERE/manage.py" poll "$END" 2>>"$OUT/mgmt-client.log" &
python3 -I "$HERE/plugins.py" client --end "$END" --stats "$OUT/plugins.json" \
    --events "$OUT/plugins-events.log" 2>>"$OUT/plugins-client.log" &
# Fixture origins were started before the twelve load clients.
LOAD=$(jobs -p | tail -n 12)

echo 'ts,h2c,h2tls,cert_sha256,reload_ok' > "$OUT/protocol.csv"
probe_protocol() {
    python3 "$HERE/probe.py" >> "$OUT/protocol.csv"
}

sample() {
    local pid
    pid=$(cat "$RUN/conduit.pid" 2>/dev/null) || return
    [ -d "/proc/$pid" ] || { echo "$(date +%s),$pid,dead" >>"$OUT/samples.csv"; return; }
    local rss fds thr cpu up ws cli tw m
    rss=$(awk '/^VmRSS/ {print $2}' "/proc/$pid/status")
    fds=$(ls "/proc/$pid/fd" | wc -l)
    thr=$(ls "/proc/$pid/task" | wc -l)
    cpu=$(awk '{print $14 + $15}' "/proc/$pid/stat")
    up=$(ss -Htn state established '( dport = :9001 or dport = :9002 or dport = :9003 or dport = :9443 or dport = :9101 or dport = :9102 )' | wc -l)
    ws=$(ss -Htn state established '( dport = :9100 )' | wc -l)
    cli=$(ss -Htn state established '( sport = :8080 or sport = :8443 )' | wc -l)
    tw=$(ss -Htn state time-wait | wc -l)
    m=$(curl -sf --max-time 5 http://127.0.0.1:9180/metrics | awk '
        $1 == "conduit_access_log_dropped_total" {d = $2}
        $1 == "conduit_upstream_reuse_lost_total" {r = $2}
        END {printf "%s,%s", d + 0, r + 0}')
    local db
    db=$(python3 -I "$HERE/manage.py" db 2>>"$OUT/mgmt-client.log") || db=",,,,,,"
    echo "$(date +%s),$pid,$rss,$fds,$thr,$cpu,$up,$ws,$cli,$tw,$m,$db" >>"$OUT/samples.csv"
    probe_protocol
}
[ -s "$OUT/samples.csv" ] || echo "ts,pid,rss_kb,fds,threads,cpu_ticks,upstream_conns,ws_conns,client_conns,time_wait,log_dropped,reuse_lost,db_kb,wal_kb,revisions,revisions_kept,audit,sessions,ops_not_active" >"$OUT/samples.csv"

# Counts the lines of a finished access log and keeps the ones with an error or a 4xx/5xx
# status, so failed requests can be traced on conduit's side.
keep_log() {
    [ -f "$1" ] || return 0
    echo "$(date +%s) $(wc -l <"$1")" >>"$OUT/logcount.txt"
    grep -E '"error":|"status":[45]' "$1" >>"$OUT/access-errors.log"
}

rotate_log() {
    [ -f "$RUN/access.log" ] && [ ! -e "$RUN/access.log.1" ] || return 0
    mv "$RUN/access.log" "$RUN/access.log.1" || return 0
    event "access log rotated"
    sleep 12 # the writer notices within 5 s and flushes every 20 ms
    keep_log "$RUN/access.log.1"
    rm -f "$RUN/access.log.1"
}

flap() {
    sudo -n nft add rule inet soak input iif lo tcp dport 9002 reject with tcp reset
    event "flap 9002 down"
    sleep "$(every 30)"
    sudo -n nft flush chain inet soak input
    event "flap 9002 up"
}

upgrade() {
    local old
    old=$(cat "$RUN/conduit.pid")
    # systemctl reload in deploy/conduit.service: the new daemon returns once it waits for
    # the listeners, then the old process hands them over on SIGQUIT.
    "$BIN" run -d -u -c "$CFG" || { event "upgrade: new process failed"; return 1; }
    # The event is written once the old process is gone; quit= is when the upgrade began,
    # exit_s how long the old process took to stop.
    local quit=$EPOCHREALTIME
    kill -QUIT "$old"
    for _ in $(seq 300); do [ -d "/proc/$old" ] || break; sleep 0.1; done
    local exit_s served
    exit_s=$(awk -v a="$quit" -v b="$EPOCHREALTIME" 'BEGIN {printf "%.1f", b - a}')
    served=$(curl -sf --max-time 5 -H "$AUTH" http://127.0.0.1:9180/status |
        python3 -c 'import json,sys; print(json.load(sys.stdin)["pid"])')
    event "upgrade old=$old new=$(cat "$RUN/conduit.pid") served_by=$served old_gone=$([ -d "/proc/$old" ] && echo no || echo yes) quit=${quit%.*} exit_s=$exit_s"
    if [ -d "/proc/$old" ] || [ "$served" != "$(cat "$RUN/conduit.pid")" ]; then
        event "upgrade: handover failed"
        return 1
    fi
}

# One configuration change: it changes the peer reuse signature (http2_max_streams 32 <-> 64)
# while existing gRPC streams remain open, by the file and SIGHUP, the API, the CLI or an API
# rollback in turn, and waits until conduit runs it.
change() {
    local kinds=(file api cli rollback) r
    r=$(python3 -I "$HERE/manage.py" change "${kinds[$1]}" "$changes" 2>>"$OUT/mgmt-client.log")
    event "reload via=${kinds[$1]} state=${r% *} revision=${r#* }"
}
busy() { [ -n "$1" ] && kill -0 "$1" 2>/dev/null; }
CHANGE=
changes=0

next_sample=$START
next_flap=$((START + $(every 600) + $(every 150)))
next_reload=$((START + $(every 150)))
next_log=$((START + $(every 900)))
next_cert=$((START + $(every 1800)))
# Upgrade times: a third into the second window after a whole hour, the one without a flap,
# and away from the reloads (which come half a window in).
upgrades=()
for h in $UPGRADE_AT; do
    upgrades+=("$(awk -v s="$START" -v h="$h" -v k="$SCALE" -v w="$WINDOW" \
        'BEGIN {printf "%d", s + h * 3600 / k + w * 4 / 3}')")
done
while [ "$(date +%s)" -lt "$END" ]; do
    now=$(date +%s)
    if [ "$now" -ge "$next_sample" ]; then
        sample
        next_sample=$((now + 30))
    fi
    if [ "$now" -ge "$next_flap" ]; then
        flap &
        next_flap=$((next_flap + $(every 600)))
    fi
    if [ "$now" -ge "$next_reload" ] && ! busy "$CHANGE"; then
        change $((changes % 4)) &
        CHANGE=$!
        changes=$((changes + 1))
        next_reload=$((next_reload + $(every 300)))
    fi
    if [ "$now" -ge "$next_log" ]; then
        rotate_log &
        next_log=$((next_log + $(every 1800)))
    fi
    if [ "$now" -ge "$next_cert" ]; then
        cert
        event "certificate rotated"
        next_cert=$((next_cert + $(every 3600)))
    fi
    if [ "${#upgrades[@]}" -gt 0 ] && [ "$now" -ge "${upgrades[0]}" ]; then
        # A change in flight finishes first, so each change is judged on its own.
        busy "$CHANGE" && wait "$CHANGE"
        upgrade || { event "abort upgrade failed"; exit 1; }
        upgrades=("${upgrades[@]:1}")
    fi
    sleep 2
done

# shellcheck disable=SC2086
wait $LOAD
sleep 15 # a flap or log rotation still running
busy "$CHANGE" && wait "$CHANGE"
sample
curl -sf --max-time 5 http://127.0.0.1:9180/metrics >"$OUT/metrics-final.prom" || true
cleanup
trap - EXIT
keep_log "$RUN/access.log"
# The database once conduit has closed it: operations by state, revisions, integrity.
python3 -I "$HERE/manage.py" final >"$OUT/management.json" 2>>"$OUT/mgmt-client.log"
event "end"
python3 -I "$HERE/report.py" "$OUT" --strict >"$OUT/report.txt" 2>&1
