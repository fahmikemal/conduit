#!/usr/bin/env bash
# The package under systemd on Ubuntu 22.04 (the production host's base), in a container:
# install without a config (enabled, not started), start, a graceful upgrade under steady
# traffic (no failed request, TLS sessions resume across it), an upgrade with a broken config
# (package installed, old process keeps serving), remove (stopped, state kept) and purge.
#   scripts/deb-check.sh [path/to/conduit]     # default dist/conduit
set -euo pipefail
cd "$(dirname "$0")/.."
bin=${1:-dist/conduit}
engine=$(command -v podman || command -v docker)
image=localhost/conduit-deb-check:jammy
work=$(mktemp -d)
name="conduit-deb-check-$$"
cleanup() { "$engine" rm -f -t 0 "$name" >/dev/null 2>&1 || true; rm -rf "$work"; }
trap cleanup EXIT

"$engine" build -q -t "$image" packaging/deb/check >/dev/null
base=$(DEB_OUT="$work" scripts/build-deb.sh "$bin" | awk '{print $1}')
version=$(basename "$base" | sed 's/^conduit_//; s/_amd64.deb$//')
DEB_VERSION="${version%-*}-2" DEB_OUT="$work" scripts/build-deb.sh "$bin" >/dev/null
DEB_VERSION="${version%-*}-3" DEB_OUT="$work" scripts/build-deb.sh "$bin" >/dev/null
v1="conduit_${version}_amd64.deb"
v2="conduit_${version%-*}-2_amd64.deb"
v3="conduit_${version%-*}-3_amd64.deb"

"$engine" run -d --name "$name" --systemd=always --security-opt label=disable \
  -v "$work:/debs:ro" "$image" >/dev/null
x() { "$engine" exec "$name" bash -c "$1"; }
ok() { echo "ok   $1"; }
fail() { echo "FAIL $1" >&2; x 'journalctl -u conduit --no-pager | tail -30' >&2 || true; exit 1; }
for _ in $(seq 50); do
  x 'systemctl is-system-running 2>/dev/null' | grep -qE 'running|degraded' && break
  sleep 0.2
done

# 1. First install, no config yet: user, /etc/conduit, enabled, not started.
msg=$(x "dpkg -i /debs/$v1 2>&1")
x 'getent passwd conduit >/dev/null' || fail "conduit user created"
[ "$(x 'stat -c %a:%U:%G /etc/conduit')" = "750:root:conduit" ] || fail "/etc/conduit 0750 root:conduit"
x 'systemctl is-enabled conduit' | grep -q enabled || fail "unit enabled"
x 'systemctl is-active conduit || true' | grep -q inactive || fail "not started without a config"
grep -q "write /etc/conduit/conduit.yaml" <<<"$msg" || fail "hint about the missing config"
[ "$(x 'readlink -f /usr/bin/conduit')" = /usr/bin/conduit ] || fail "binary in /usr/bin"
ok "install without a config: user, /etc/conduit, enabled, not started"

# 2. A config (HTTP + TLS to a local origin), then start.
x 'mkdir -p /srv/origin && echo hello > /srv/origin/index.html
   cat > /etc/systemd/system/origin.service <<UNIT
[Service]
ExecStart=/usr/bin/python3 -m http.server 9000 --bind 127.0.0.1 --directory /srv/origin
UNIT
   systemctl daemon-reload && systemctl start origin
   cd /etc/conduit && openssl req -x509 -newkey ec -pkeyopt ec_paramgen_curve:P-256 -nodes \
     -keyout app.key -out app.crt -days 2 -subj /CN=app.test -addext subjectAltName=DNS:app.test \
     2>/dev/null && chgrp conduit app.key && chmod 0640 app.key
   cat > conduit.yaml <<YAML
server:
  shutdown_grace: 2s
listen:
  http: ["127.0.0.1:8080"]
  https: ["127.0.0.1:8443"]
tls:
  certs:
    - { name: app, cert: /etc/conduit/app.crt, key: /etc/conduit/app.key }
sites:
  - id: app
    hosts: [app.test]
    upstream: http://127.0.0.1:9000
YAML'
x 'systemctl start conduit' || fail "start"
x 'for i in $(seq 50); do curl -sf -H "Host: app.test" http://127.0.0.1:8080/ >/dev/null && exit 0; sleep 0.2; done; exit 1' \
  || fail "serves after start"
[ "$(x 'stat -c %a /var/lib/conduit/tls-tickets/keys')" = 600 ] || fail "ticket keys in the state directory"
ok "started from the config; ticket keys in /var/lib/conduit/tls-tickets"

# 3. Upgrade under steady traffic: one graceful handover, no failed request, sessions resume.
# A request and its response, so that the TLS 1.3 ticket (sent after the handshake) is read.
tls() { x "printf 'GET / HTTP/1.0\\r\\nHost: app.test\\r\\n\\r\\n' | openssl s_client -connect 127.0.0.1:8443 -servername app.test -ign_eof $* 2>/dev/null"; }
for v in 3 2; do
  tls "-tls1_$v -sess_out /tmp/s1$v" >/dev/null
  tls "-tls1_$v -sess_in /tmp/s1$v" | grep '^Reused' >/dev/null || fail "TLS 1.$v session resumed before the upgrade"
done
pid1=$(x 'systemctl show -p MainPID --value conduit')
x 'rm -f /tmp/load; (end=$((SECONDS+12)); while [ $SECONDS -lt $end ]; do
     curl -s -o /dev/null -w "%{http_code}\n" -H "Host: app.test" http://127.0.0.1:8080/ >>/tmp/load
     sleep 0.02; done) >/dev/null 2>&1 &'
sleep 2
x "dpkg -i /debs/$v2 >/dev/null 2>&1" || fail "upgrade installs"
sleep 11
pid2=$(x 'systemctl show -p MainPID --value conduit')
[ "$pid1" != "$pid2" ] || fail "a new process after the upgrade"
x 'systemctl is-active conduit || true' | grep -q '^active' || fail "active after the upgrade"
total=$(x 'wc -l </tmp/load'); bad=$(x 'grep -vc "^200$" /tmp/load || true')
[ "$total" -gt 100 ] && [ "$bad" = 0 ] || fail "upgrade under load: $bad of $total requests failed"
x "dpkg-query -W -f '\${Version}' conduit" | grep -q -- '-2$' || fail "version after upgrade"
for v in 3 2; do
  tls "-tls1_$v -sess_in /tmp/s1$v" | grep '^Reused' >/dev/null || fail "TLS 1.$v session resumed after the upgrade"
done
ok "upgrade: PID $pid1 → $pid2, $total requests during it, 0 failed; TLS 1.2 and 1.3 sessions resumed"

# 4. Upgrade with a broken config: installed, warned, old process still serving.
x 'cp /etc/conduit/conduit.yaml /tmp/good.yaml && echo "nonsense: [" >> /etc/conduit/conduit.yaml'
msg=$(x "dpkg -i /debs/$v3 2>&1") || fail "dpkg -i with a broken config exits 0"
grep -q "previous process is still serving" <<<"$msg" || fail "warning about the failed reload"
[ "$(x 'systemctl show -p MainPID --value conduit')" = "$pid2" ] || fail "old process kept"
x 'curl -sf -H "Host: app.test" http://127.0.0.1:8080/ >/dev/null' || fail "still serving"
x 'cp /tmp/good.yaml /etc/conduit/conduit.yaml && systemctl reload conduit' || fail "reload after fixing"
ok "broken config: package installed, old process kept serving, reload after the fix works"

# 5. Remove: stopped, state kept. Purge: conffiles gone, state still kept.
x 'dpkg -r conduit >/dev/null 2>&1' || fail "remove"
x 'systemctl is-active conduit || true' | grep -q inactive || fail "stopped on remove"
x 'test ! -e /usr/bin/conduit && test -e /var/lib/conduit/tls-tickets/keys && test -e /etc/logrotate.d/conduit' \
  || fail "remove keeps state and conffiles, drops the binary"
x 'dpkg -P conduit >/dev/null 2>&1' || fail "purge"
x 'test ! -e /etc/logrotate.d/conduit && test -e /var/lib/conduit/tls-tickets/keys && test -e /etc/conduit/conduit.yaml' \
  || fail "purge drops conffiles, keeps state and the config"
ok "remove stops and keeps state; purge drops the logrotate file, keeps /etc/conduit and /var/lib/conduit"
"$engine" rm -f -t 0 "$name" >/dev/null

# 6. Moving a host installed by hand from deploy/ (binary in /usr/local/bin, unit in
#    /etc/systemd/system) to the package, under steady traffic, as README describes.
"$engine" run -d --name "$name" --systemd=always --security-opt label=disable \
  -v "$work:/debs:ro" -v "$PWD/deploy:/deploy:ro" -v "$(realpath "${MIGRATE_FROM:-$bin}"):/old:ro" \
  "$image" >/dev/null
for _ in $(seq 50); do
  x 'systemctl is-system-running 2>/dev/null' | grep -qE 'running|degraded' && break
  sleep 0.2
done
x 'useradd --system --user-group --home-dir /home/conduit --shell /usr/sbin/nologin conduit
   install -d -m 0770 -o conduit -g conduit /etc/conduit
   install -m 0755 /old /usr/local/bin/conduit
   sed /ReadWritePaths=/d /deploy/conduit.service > /etc/systemd/system/conduit.service
   echo "ReadWritePaths=/etc/conduit" >> /etc/systemd/system/conduit.service
   install -m 0644 /deploy/conduit.logrotate /etc/logrotate.d/conduit
   mkdir -p /srv/origin && echo hello > /srv/origin/index.html
   printf "[Service]\nExecStart=/usr/bin/python3 -m http.server 9000 --bind 127.0.0.1 --directory /srv/origin\n" \
     > /etc/systemd/system/origin.service
   printf "server:\n  shutdown_grace: 2s\nlisten:\n  http: [\"127.0.0.1:8080\"]\nsites:\n  - id: app\n    hosts: [app.test]\n    upstream: http://127.0.0.1:9000\n" \
     > /etc/conduit/conduit.yaml
   chown conduit:conduit /etc/conduit/conduit.yaml
   systemctl daemon-reload && systemctl start origin && systemctl enable --now conduit' >/dev/null 2>&1 \
  || fail "manual install starts"
x 'for i in $(seq 50); do curl -sf -H "Host: app.test" http://127.0.0.1:8080/ >/dev/null && exit 0; sleep 0.2; done; exit 1' \
  || fail "manual install serves"
pid1=$(x 'systemctl show -p MainPID --value conduit')
x 'rm -f /tmp/load; (end=$((SECONDS+12)); while [ $SECONDS -lt $end ]; do
     curl -s -o /dev/null -w "%{http_code}\n" -H "Host: app.test" http://127.0.0.1:8080/ >>/tmp/load
     sleep 0.02; done) >/dev/null 2>&1 &'
sleep 2
msg=$(x "cp /etc/systemd/system/conduit.service /root/conduit.service.pre-deb
         rm /etc/systemd/system/conduit.service
         dpkg -i /debs/$v1 </dev/null 2>&1
         ln -sf /usr/bin/conduit /usr/local/bin/conduit") || fail "migration steps"
sleep 11
pid2=$(x 'systemctl show -p MainPID --value conduit')
[ "$pid1" != "$pid2" ] || fail "one handover during the migration"
exe=$(x 'tr "\\0" " " </proc/$(systemctl show -p MainPID --value conduit)/cmdline | cut -d" " -f1')
[ "$exe" = /usr/bin/conduit ] || fail "the packaged binary serves after the migration (got $exe)"
x 'systemctl show -p FragmentPath --value conduit' | grep -q '^/lib/systemd/system/conduit.service$\|^/usr/lib/systemd/system/conduit.service$' \
  || fail "the packaged unit is in use"
total=$(x 'wc -l </tmp/load'); bad=$(x 'grep -vc "^200$" /tmp/load || true')
[ "$total" -gt 100 ] && [ "$bad" = 0 ] || fail "migration under load: $bad of $total requests failed"
[ "$(x 'stat -c %a:%U /etc/conduit')" = "770:conduit" ] || fail "/etc/conduit left as it was"
x 'systemctl reload conduit' || fail "reload after the migration"
grep -q "overrides the packaged unit" <<<"$msg" && fail "no override warning expected"
x 'systemctl show -p ReadWritePaths --value conduit' | grep -q /etc/conduit \
  || fail "the packaged unit lets management write /etc/conduit"
ok "manual install → package: PID $pid1 → $pid2, $total requests during it, 0 failed, packaged unit and binary in use"
echo "deb check passed: $(basename "$base")"
