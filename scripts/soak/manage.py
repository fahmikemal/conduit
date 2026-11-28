"""Management side of the soak test, standard library only.

  manage.py change KIND N
      One configuration change, toggling http2_max_streams (32 <-> 64) on the four HTTP/2
      pools. KIND: api (patch + apply with the admin token), cli (`conduit manage config
      edit`), rollback (the API rolls back to the revision before the latest), file (the file
      edited in place and SIGHUP sent: wait until conduit records it). Waits for
      the outcome and appends a line to OUT/ops.csv; prints "STATE REVISION" for the event.
  manage.py poll END
      Polls like an open console tab until END: /status every 5 s with ETag, the summary and
      the configuration every 10 s, revisions, audit and the session every 60 s, the console
      page and its assets every 5 min. Signs in with a password session and signs in again
      when the session ends. Counts go to OUT/mgmt.json, failures with their time to
      OUT/mgmt-events.log.
  manage.py db
      One sample of the management database (read-only): "db_kb,wal_kb,revisions,
      revisions_kept,audit,sessions,operations_not_active".
  manage.py final
      After conduit stopped: the database's final state as JSON (operations by state,
      revisions by source, audit by action and outcome, integrity check, file sizes).

Environment: RUN (the run directory), OUT, BIN (the conduit binary), CFG.
"""

import collections
import http.cookiejar
import json
import os
import re
import signal
import sqlite3
import subprocess
import sys
import time
import urllib.error
import urllib.request

RUN = os.environ["RUN"]
OUT = os.environ.get("OUT", "")
API = "http://127.0.0.1:9180/api/v1"
DB = os.path.join(RUN, "management.db")
POOLS = ("h2c", "h2tls", "grpc", "grpctls")


def secret(name):
    with open(os.path.join(RUN, name)) as f:
        return f.read().strip()


def call(method, path, body=None, headers=None, opener=None, timeout=10):
    """(status, headers, parsed JSON or raw bytes); HTTP errors are answers, not exceptions."""
    data = json.dumps(body).encode() if body is not None else None
    h = {"Content-Type": "application/json"} if data is not None else {}
    h.update(headers or {})
    req = urllib.request.Request(API + path if path.startswith("/") else path, data=data, headers=h, method=method)
    try:
        with (opener or urllib.request.build_opener()).open(req, timeout=timeout) as r:
            raw, status, hdrs = r.read(), r.status, r.headers
    except urllib.error.HTTPError as e:
        raw, status, hdrs = e.read(), e.code, e.headers
    ctype = hdrs.get("Content-Type", "")
    return status, hdrs, json.loads(raw) if raw and ctype.startswith("application/json") else raw


# ---------------------------------------------------------------------------------------
# Changes


def token_headers():
    return {"Authorization": "Bearer " + secret("admin.token")}


def latest():
    status, _, body = call("GET", "/config", headers=token_headers())
    if status != 200:
        raise RuntimeError(f"GET /config answered {status}: {body}")
    return body


def current_streams():
    status, _, body = call("GET", "/config/value?path=upstreams.h2c.http2_max_streams", headers=token_headers())
    if status != 200:
        raise RuntimeError(f"GET /config/value answered {status}: {body}")
    return int(body["value"])


def wait_operation(op, deadline):
    while op["state"] not in ("active", "failed", "rolled_back") and time.time() < deadline:
        time.sleep(0.2)
        status, _, body = call("GET", f"/operations/{op['id']}", headers=token_headers())
        if status == 200:
            op = body
    return op


def change(kind, n):
    t0 = time.time()
    key = f"soak-{int(t0)}-{n}"
    op_id, state, revision, error = "", "", "", ""
    try:
        if kind == "file":
            # An operator's edit: the file in place (temporary file and rename), then
            # SIGHUP. conduit records it as an external revision once the reload ran.
            before = latest()["revision"]
            cfg = os.environ["CFG"]
            with open(cfg) as f:
                text = f.read()
            old, new = (32, 64) if "http2_max_streams: 32" in text else (64, 32)
            with open(cfg + ".tmp", "w") as f:
                f.write(text.replace(f"http2_max_streams: {old}", f"http2_max_streams: {new}"))
            os.replace(cfg + ".tmp", cfg)
            os.kill(int(secret("conduit.pid")), signal.SIGHUP)
            while time.time() < t0 + 20:
                c = latest()
                if c["revision"] and c["revision"] > before and c["in_sync"]:
                    state, revision = "recorded", c["revision"]
                    break
                time.sleep(0.5)
            else:
                state, error = "not_recorded", f"latest revision still {latest()['revision']}"
        elif kind in ("api", "cli"):
            new = 64 if current_streams() == 32 else 32
            base = latest()["revision"]
            if kind == "api":
                ops = [{"op": "set", "path": f"upstreams.{p}.http2_max_streams", "value": new} for p in POOLS]
                status, _, body = call("POST", "/config/patch", {"base_revision": base, "ops": ops}, token_headers())
                if status != 200 or not body["validation"]["changed"]:
                    raise RuntimeError(f"patch answered {status}: {body}")
                status, _, body = call(
                    "POST", "/config/apply", {"base_revision": base, "document": body["document"]},
                    {**token_headers(), "Idempotency-Key": key},
                )
                if status != 200:
                    raise RuntimeError(f"apply answered {status}: {body}")
                op = wait_operation(body["operation"], t0 + 20)
                op_id, state, revision, error = op["id"], op["state"], op.get("result_revision") or "", op.get("error") or ""
            else:
                args = [os.environ["BIN"], "manage", "-c", os.environ["CFG"], "config", "edit",
                        "--base-revision", str(base), "--idempotency-key", key]
                for p in POOLS:
                    args += ["--set", f"upstreams.{p}.http2_max_streams={new}"]
                r = subprocess.run(args, capture_output=True, text=True, timeout=60)
                m = re.search(r"operation (\d+) (?:\(replayed\))?: (\w+) \(revision (\S+)\)(?:: (.*))?", r.stdout)
                if not m:
                    raise RuntimeError(f"conduit manage exited {r.returncode}: {r.stdout.strip()} {r.stderr.strip()}")
                op_id, state, revision, error = m.group(1), m.group(2), m.group(3), m.group(4) or ""
        elif kind == "rollback":
            base = latest()["revision"]
            status, _, body = call("POST", f"/revisions/{base - 1}/rollback", {"base_revision": base},
                                   {**token_headers(), "Idempotency-Key": key})
            if status != 200:
                raise RuntimeError(f"rollback answered {status}: {body}")
            op = wait_operation(body["operation"], t0 + 20)
            op_id, state, revision, error = op["id"], op["state"], op.get("result_revision") or "", op.get("error") or ""
        else:
            raise SystemExit(f"unknown change kind {kind}")
    except Exception as e:  # recorded, never raised: the soak goes on
        state = state or "error"
        error = f"{type(e).__name__}: {e}"
    seconds = time.time() - t0
    new_file = not os.path.exists(os.path.join(OUT, "ops.csv"))
    with open(os.path.join(OUT, "ops.csv"), "a") as f:
        if new_file:
            f.write("ts,kind,operation,state,revision,seconds,error\n")
        f.write(f"{int(t0)},{kind},{op_id},{state},{revision},{seconds:.2f},{json.dumps(error)}\n")
    print(state, revision or "-")


# ---------------------------------------------------------------------------------------
# A console tab


def poll(end):
    jar = http.cookiejar.CookieJar()
    opener = urllib.request.build_opener(urllib.request.HTTPCookieProcessor(jar))
    stats = collections.Counter()
    events = open(os.path.join(OUT, "mgmt-events.log"), "a", buffering=1)
    etag = None

    def failure(what, detail):
        stats["errors"] += 1
        events.write(f"{time.time():.3f} {what}: {detail}\n")

    def login():
        status, _, body = call("POST", "/auth/login", {"username": "soak", "password": secret("admin.pass")}, opener=opener)
        stats["logins"] += 1
        if status != 200:
            failure("login", f"{status} {body}")
        return status == 200

    def get(name, path, headers=None):
        """One GET as the console does it; a 401 signs in again and retries once."""
        for attempt in (1, 2):
            try:
                status, hdrs, body = call("GET", path, headers=headers, opener=opener)
            except Exception as e:
                failure(name, f"{type(e).__name__}: {e}")
                return None, None, None
            if status == 401 and attempt == 1:
                stats["session_ended"] += 1
                if not login():
                    return None, None, None
                continue
            stats[f"{name} {status}"] += 1
            if status not in (200, 304):
                failure(name, f"{status} {str(body)[:200]}")
            return status, hdrs, body
        return None, None, None

    def console_page():
        status, _, page = get("console", "http://127.0.0.1:9180/console/")
        if status == 200:
            for asset in sorted(set(re.findall(rb'/console/assets/[\w.-]+', page))):
                get("asset", "http://127.0.0.1:9180" + asset.decode())

    login()
    due = collections.defaultdict(float)
    every = {
        "status": 5, "summary": 10, "config": 10, "revisions": 60, "audit": 60,
        "session": 60, "console": 300,
        "security_decisions": 15, "security_threats": 15,
        "security_limits": 15, "security_bots": 15, "security_whitelist": 30,
    }
    while time.time() < end:
        now = time.time()
        for name, period in every.items():
            if now < due[name]:
                continue
            due[name] = now + period
            if name == "status":
                status, hdrs, _ = get("status", "/status", {"If-None-Match": etag} if etag else None)
                if status == 200:
                    etag = hdrs.get("ETag")
            elif name == "summary":
                get("summary", "/metrics/summary")
            elif name == "config":
                get("config", "/config")
            elif name == "revisions":
                get("revisions", "/revisions?limit=20")
            elif name == "audit":
                get("audit", "/audit?limit=50")
            elif name == "session":
                get("session", "/auth/session")
            elif name == "console":
                console_page()
            elif name == "security_decisions":
                get("security_decisions", "/security/decisions")
            elif name == "security_threats":
                get("security_threats", "/security/threats")
            elif name == "security_limits":
                get("security_limits", "/security/limits")
            elif name == "security_bots":
                get("security_bots", "/security/bots")
            elif name == "security_whitelist":
                get("security_whitelist", "/security/whitelist")
        with open(os.path.join(OUT, "mgmt.json.tmp"), "w") as f:
            json.dump(dict(stats), f, sort_keys=True)
        os.replace(os.path.join(OUT, "mgmt.json.tmp"), os.path.join(OUT, "mgmt.json"))
        time.sleep(max(0.0, min(1.0, end - time.time())))


# ---------------------------------------------------------------------------------------
# The database


def size_kb(path):
    try:
        return os.path.getsize(path) // 1024
    except OSError:
        return 0


def db_sample():
    # Short read-only queries, so the sampler never holds back a checkpoint.
    conn = sqlite3.connect(f"file:{DB}?mode=ro", uri=True, timeout=5)
    try:
        q = lambda sql: conn.execute(sql).fetchone()[0]
        values = [
            q("SELECT count(*) FROM revisions"),
            q("SELECT count(*) FROM revisions WHERE content IS NOT NULL"),
            q("SELECT count(*) FROM audit"),
            q("SELECT count(*) FROM sessions"),
            q("SELECT count(*) FROM operations WHERE state != 'active'"),
        ]
    finally:
        conn.close()
    print(",".join(str(v) for v in [size_kb(DB), size_kb(DB + "-wal")] + values))


def final():
    sizes = {"db_kb": size_kb(DB), "wal_kb": size_kb(DB + "-wal")}
    conn = sqlite3.connect(f"file:{DB}?mode=ro", uri=True, timeout=5)
    try:
        rows = lambda sql: [list(r) for r in conn.execute(sql).fetchall()]
        result = {
            **sizes,
            "integrity_check": conn.execute("PRAGMA integrity_check").fetchone()[0],
            "operations_by_kind_state": rows("SELECT kind, state, count(*) FROM operations GROUP BY 1, 2 ORDER BY 1, 2"),
            "operations_not_active": rows("SELECT id, kind, state, error FROM operations WHERE state != 'active' ORDER BY id LIMIT 20"),
            "revisions_by_source": rows("SELECT source, count(*) FROM revisions GROUP BY 1 ORDER BY 1"),
            "revisions": conn.execute("SELECT count(*) FROM revisions").fetchone()[0],
            "revisions_kept": conn.execute("SELECT count(*) FROM revisions WHERE content IS NOT NULL").fetchone()[0],
            "audit_by_action_outcome": rows("SELECT action, outcome, count(*) FROM audit GROUP BY 1, 2 ORDER BY 3 DESC"),
            "sessions": conn.execute("SELECT count(*) FROM sessions").fetchone()[0],
        }
    finally:
        conn.close()
    print(json.dumps(result, indent=2))


if __name__ == "__main__":
    cmd = sys.argv[1] if len(sys.argv) > 1 else ""
    if cmd == "change":
        change(sys.argv[2], sys.argv[3])
    elif cmd == "poll":
        poll(float(sys.argv[2]))
    elif cmd == "db":
        db_sample()
    elif cmd == "final":
        final()
    else:
        raise SystemExit(__doc__)
