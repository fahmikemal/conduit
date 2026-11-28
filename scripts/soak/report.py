"""Summarize a soak run: report.py OUT_DIR. Standard library only."""

import collections
import csv
import datetime
import glob
import json
import os
import re
import statistics
import sys
import time

out = sys.argv[1]
fmt = lambda ts: time.strftime("%H:%M", time.localtime(ts))
path = lambda name: os.path.join(out, name)

events = []
for line in open(path("events.log")):
    ts, what = line.split(" ", 1)
    events.append((int(ts), what.strip()))
start = events[0][0]
end = max(e[0] for e in events)
kinds = collections.Counter(w.split(" ")[0] for _, w in events)
print(f"Run: {time.ctime(start)} → {time.ctime(end)} ({(end - start) / 3600:.1f} h)")
print("  ", events[0][1])
print("Events:", ", ".join(f"{k} {v}" for k, v in sorted(kinds.items())))
for _, w in events:
    if w.startswith("upgrade"):
        print("  ", w)

# Disruptions as (begin, end, kind). An upgrade runs from SIGQUIT (quit=) until the old
# process is gone, when its event is written; runs from before quit= existed get the 30 s
# the harness waits at most. A flap runs from "down" to the next "up".
disruptions = []
for t, w in events:
    if w.startswith("upgrade "):
        m = re.search(r"\bquit=(\d+)", w)
        disruptions.append((int(m.group(1)) if m else t - 30, t, "upgrade"))
    elif w.startswith("flap") and w.endswith("down"):
        up = next((u for u, x in events if u >= t and x.startswith("flap") and x.endswith("up")), t + 30)
        disruptions.append((t, up, "flap"))


def causes(t0, t1, before=60, after=0):
    """Kinds of disruption overlapping [t0 - before, t1 + after]."""
    return sorted({k for a, b, k in disruptions if a <= t1 + after and b >= t0 - before})


# Process samples, bucketed by hour. A sample of a dead process is "ts,pid,dead".
all_rows = list(csv.DictReader(open(path("samples.csv"))))
rows = [r for r in all_rows if (r.get("rss_kb") or "").isdigit()]
dead = sum(1 for r in all_rows if r.get("rss_kb") == "dead")
print(f"\nSamples: {len(rows)} (dead process seen in {dead})")
if not rows:
    sys.exit("No usable process samples; the soak did not reach the load phase.")
cols = ["rss_kb", "fds", "threads", "upstream_conns", "ws_conns", "client_conns", "time_wait"]
hours = collections.defaultdict(list)
for r in rows:
    hours[(int(r["ts"]) - start) // 3600].append(r)
print("hour " + " ".join(f"{c:>14}" for c in cols) + "  cpu%")
for h in sorted(hours):
    rs = hours[h]
    med = [statistics.median(float(r[c]) for r in rs) for c in cols]
    # CPU: ticks (1/100 s) over the hour, per process (upgrades restart the counter).
    cpu = 0.0
    by_pid = collections.defaultdict(list)
    for r in rs:
        by_pid[r["pid"]].append(r)
    span = 0
    for pr in by_pid.values():
        if len(pr) > 1:
            cpu += float(pr[-1]["cpu_ticks"]) - float(pr[0]["cpu_ticks"])
            span += int(pr[-1]["ts"]) - int(pr[0]["ts"])
    cpu_pct = cpu / span if span else 0
    partial = "  (partial)" if len(rs) < 60 else ""
    print(f"{h:>4} " + " ".join(f"{m:>14.0f}" for m in med) + f"  {cpu_pct:5.1f}{partial}")
# Compare whole hours only: the last bucket can hold just the sample taken after the load
# stopped.
full = [h for h in sorted(hours) if len(hours[h]) >= 60]
if len(full) >= 3:
    first, last = full[1], full[-1]
    for c in ("rss_kb", "fds", "threads"):
        a = statistics.median(float(r[c]) for r in hours[first])
        b = statistics.median(float(r[c]) for r in hours[last])
        print(f"{c}: hour {first} median {a:.0f}, hour {last} median {b:.0f} ({b - a:+.0f})")


def slope(points):
    """Least-squares slope of (x, y) points, or 0 for fewer than two distinct x."""
    if len(points) < 2:
        return 0.0
    mx = statistics.fmean(x for x, _ in points)
    my = statistics.fmean(y for _, y in points)
    sxx = sum((x - mx) ** 2 for x, _ in points)
    return sum((x - mx) * (y - my) for x, y in points) / sxx if sxx else 0.0


# Upgrades start a new process, which hides growth within one process from the hourly
# medians: RSS of each process 15 minutes in, at its end, its peak, and its trend from
# 15 minutes in to the end.
print("Per process:")
procs = collections.OrderedDict()
for r in rows:
    # The run's last sample is taken after the load stopped.
    if r.get("client_conns") not in (None, "", "0"):
        procs.setdefault(r["pid"], []).append(r)
mb = lambda r: int(r["rss_kb"]) / 1024
for pid, pr in procs.items():
    t0 = int(pr[0]["ts"])
    warm = [r for r in pr if int(r["ts"]) - t0 >= 900]
    baseline = warm or pr
    baseline_min = (int(baseline[0]["ts"]) - t0) / 60
    trend = (
        f"{slope([((int(r['ts']) - t0) / 3600, mb(r)) for r in warm]):+.2f} MB/h"
        if len(warm) >= 2 else "unavailable (<2 samples after 15 min)"
    )
    age = int(pr[-1]["ts"]) - t0
    duration = f"{age / 3600:.1f} h" if age >= 3600 else f"{age / 60:.1f} min"
    print(
        f"  pid {pid}: {duration}, RSS {mb(baseline[0]):.1f} MB at {baseline_min:.0f} min, "
        f"{mb(pr[-1]):.1f} MB at the end, peak {max(mb(r) for r in pr):.1f} MB, "
        f"trend {trend}; fds {min(int(r['fds']) for r in baseline)}–{max(int(r['fds']) for r in baseline)}"
    )
print(f"max RSS {max(mb(r) for r in rows):.1f} MB, max fds {max(int(r['fds']) for r in rows)}")
print(f"access log lines dropped: {rows[-1]['log_dropped']}, idle upstream reuse lost: {rows[-1]['reuse_lost']}")

# Load generator windows.
print("\nLoad (oha):")
streams = collections.defaultdict(list)
unreadable_oha = 0
for f in sorted(glob.glob(path("oha/*.json"))):
    name, ts = os.path.basename(f)[:-5].rsplit("-", 1)
    try:
        streams[name].append((int(ts), json.load(open(f))))
    except json.JSONDecodeError:
        unreadable_oha += 1
        print(f"  unreadable {f}")
total_req = 0
by_cause = collections.defaultdict(collections.Counter)
unexplained_windows = []
aborted = collections.Counter()
for name, ws in sorted(streams.items()):
    codes, errs = collections.Counter(), collections.Counter()
    p99 = []
    for ts, j in ws:
        c = collections.Counter({k: v for k, v in j.get("statusCodeDistribution", {}).items()})
        e = collections.Counter(j.get("errorDistribution", {}))
        # oha cancels what is still in flight when its window ends (HTTP/2 ignores -w).
        aborted[name] += e.pop("aborted due to deadline", 0)
        codes += c
        errs += e
        lat = j.get("latencyPercentiles") or {}
        if lat.get("p99") is not None:
            p99.append(lat["p99"] * 1000)
        bad = collections.Counter({k: v for k, v in c.items() if not k.startswith("2")}) + e
        if bad:
            cause = "+".join(causes(ts, ts + (j["summary"].get("total") or 300))) or "NO EVENT"
            by_cause[(name, cause)] += bad
            if cause == "NO EVENT":
                unexplained_windows.append((ts, name, dict(bad)))
    n = sum(codes.values()) + sum(errs.values())
    total_req += n
    ok = sum(v for k, v in codes.items() if k.startswith("2"))
    p = f"p99 median {statistics.median(p99):.2f} ms, worst {max(p99):.2f} ms" if p99 else ""
    print(f"  {name:6} {n:>11,} requests, {n - ok:>6,} failed ({100 * (n - ok) / max(n, 1):.4f}%), {p}")
    if aborted[name]:
        print(f"         plus {aborted[name]:,} cancelled by oha at the end of its windows")
print(f"  total {total_req:,} requests")
if by_cause:
    print("\nFailed requests by the disruption in their window:")
    for (name, cause), bad in sorted(by_cause.items()):
        print(f"  {name:6} {cause:14} {sum(bad.values()):>6}  {dict(bad)}")
    print(f"Windows with failures and no disruption: {len(unexplained_windows)}")
    for ts, name, bad in unexplained_windows[:20]:
        print(f"  {fmt(ts)} {name}: {bad}")

# WebSockets.
ws_unexplained_count = 0
ws_short_errors = 0
if os.path.exists(path("ws.csv")):
    w = list(csv.DictReader(open(path("ws.csv"))))
    if w:
        last = w[-1]
        ws_short_errors = int(last["short_err"])
        print(
            f"\nWebSocket: {int(last['msgs']):,} echoes on long-lived connections, "
            f"{last['errors']} errors ({last['reconnects']} reconnects); short-lived "
            f"{int(last['short_ok']):,} ok, {last['short_err']} failed"
        )
    unexplained = []
    for line in open(path("ws-events.log")) if os.path.exists(path("ws-events.log")) else []:
        t = float(line.split(" ", 1)[0])
        if not any(k == "upgrade" and a - 1 <= t <= b + 30 for a, b, k in disruptions):
            unexplained.append(line.strip())
    ws_unexplained_count = len(unexplained)
    print(f"  WebSocket errors outside an upgrade (SIGQUIT until 30 s after the old process left): {len(unexplained)}")
    for line in unexplained[:15]:
        print("   ", line)

# Access log: totals, and the lines kept because of an error or a 4xx/5xx status.
if os.path.exists(path("logcount.txt")):
    lines = sum(int(l.split()[1]) for l in open(path("logcount.txt")))
    print(f"\nAccess log: {lines:,} lines over all rotations")
if os.path.exists(path("access-errors.log")):
    kept = collections.Counter()
    for line in open(path("access-errors.log"), errors="replace"):
        try:
            d = json.loads(line)
            t = datetime.datetime.strptime(d["ts"], "%Y-%m-%dT%H:%M:%S.%fZ")
            t = t.replace(tzinfo=datetime.timezone.utc).timestamp()
        except (ValueError, KeyError):
            kept[("unreadable", "", "", "")] += 1
            continue
        cause = "+".join(causes(t, t, before=5, after=15)) or "NO EVENT"
        detail = d.get("error") or d.get("blocked_by") or ""
        kept[(cause, d.get("site", ""), str(d.get("status", "")), detail)] += 1
    print(f"  {sum(kept.values()):,} with an error or a 4xx/5xx status (cause, site, status, error/blocked_by):")
    for (cause, site, status, err), n in sorted(kept.items(), key=lambda kv: -kv[1])[:20]:
        print(f"  {n:>7} {cause:14} {site:7} {status:4} {err}")

# conduit's own log.
levels = collections.Counter()
panics = []
msgs = collections.Counter()
for line in open(path("conduit-stderr.log"), errors="replace"):
    parts = line.split(None, 3)
    if len(parts) > 1 and parts[1] in ("ERROR", "WARN", "INFO", "DEBUG"):
        levels[parts[1]] += 1
        if len(parts) == 4 and parts[1] in ("ERROR", "WARN"):
            msgs[" ".join(parts[1:4])[:110]] += 1
    if "panicked" in line:
        panics.append(line.strip())
print(f"\nconduit log: {dict(levels)}; panics: {len(panics)}")
for p in panics[:5]:
    print("  ", p)
for m, n in msgs.most_common(12):
    print(f"  {n:>7} {m}")


# Expanded harness: gRPC payload/trailer validation and actual upstream protocol probes.
grpc = None
grpc_unexpected = []
if os.path.exists(path("grpc.json")):
    grpc = json.load(open(path("grpc.json")))
    print(f"\ngRPC: {grpc}")
    for line in open(path("grpc-events.log")):
        t = float(line.split(" ", 1)[0])
        in_upgrade = any(k == "upgrade" and a - 1 <= t <= b + 30 for a, b, k in disruptions)
        shutdown_error = any(s in line for s in ("ConnectionError:", "ConnectionResetError:", "IncompleteReadError:", "TimeoutError:", "SSLError:"))
        if not (in_upgrade and shutdown_error):
            grpc_unexpected.append(line.strip())
    print(f"gRPC unexpected errors outside allowed shutdown failures: {len(grpc_unexpected)}")
    for line in grpc_unexpected[:10]:
        print("  ", line)
origin = json.load(open(path("grpc-origin.json"))) if os.path.exists(path("grpc-origin.json")) else None
probes = list(csv.DictReader(open(path("protocol.csv")))) if os.path.exists(path("protocol.csv")) else []
bad_probes = []
for r in probes:
    t = int(r["ts"])
    in_upgrade = any(k == "upgrade" and a - 1 <= t <= b + 30 for a, b, k in disruptions)
    for key in ("h2c", "h2tls"):
        value = r[key]
        if value != "HTTP/2.0" and not (value.startswith("ERROR:") and in_upgrade):
            bad_probes.append((t, key, value))
fingerprints = {r["cert_sha256"] for r in probes if len(r["cert_sha256"]) == 64}
print(f"Protocol probes: {len(probes)}, unexpected failures {len(bad_probes)}, certificate fingerprints {len(fingerprints)}")
for item in bad_probes[:10]:
    print("  ", item)

# Management: every change through it, a console tab polling, and the database staying bounded.
# Thresholds for the database are about ten times what the run should need (a few hundred
# changes, their audit records and the YAML of the newest RETENTION revisions: 1-2 MiB); the
# hourly table shows the trend.
DB_LIMIT_KB = WAL_LIMIT_KB = 16 * 1024
mgmt = None
if os.path.exists(path("ops.csv")):
    ops = list(csv.DictReader(open(path("ops.csv"))))
    by = collections.Counter((o["kind"], o["state"]) for o in ops)
    bad_ops = [o for o in ops if o["state"] not in ("active", "recorded")]
    secs = sorted(float(o["seconds"]) for o in ops)
    print(f"\nManagement changes: {len(ops)}; " + ", ".join(f"{k} {s} {n}" for (k, s), n in sorted(by.items())))
    if secs:
        print(f"  seconds until running: median {statistics.median(secs):.2f}, worst {secs[-1]:.2f}")
    for o in bad_ops[:10]:
        print(f"  {fmt(int(o['ts']))} {o['kind']} operation {o['operation']}: {o['state']} {o['error']}")
    final = json.load(open(path("management.json"))) if os.path.exists(path("management.json")) else {}
    if final:
        print(f"  database after the run: {final['db_kb']} KiB, WAL {final['wal_kb']} KiB, integrity {final['integrity_check']}")
        print(f"  operations by kind and state: {final['operations_by_kind_state']}")
        print(f"  revisions {final['revisions']} ({final['revisions_kept']} keep their YAML), by source {final['revisions_by_source']}")
        print(f"  audit records: {sum(n for _, _, n in final['audit_by_action_outcome'])}; sessions: {final['sessions']}")
    # Retention runs when a process starts and hourly: the newest RETENTION revisions keep their
    # YAML, plus the ones made since the last pass (and the running one).
    retention = int(re.search(r"\bretention=(\d+)", events[0][1]).group(1))
    db_rows = [r for r in rows if (r.get("revisions") or "").isdigit()]
    over_retention = []
    j = -1  # the last sample at least 3,660 s before the current one
    for r in db_rows:
        t = int(r["ts"])
        while j + 1 < len(db_rows) and int(db_rows[j + 1]["ts"]) <= t - 3660:
            j += 1
        made = int(r["revisions"]) - (int(db_rows[j]["revisions"]) if j >= 0 else 0)
        if int(r["revisions_kept"]) > retention + made + 1:
            over_retention.append((t, r["revisions_kept"], retention + made + 1))
    missing_db = sum(1 for r in rows if not (r.get("revisions") or "").isdigit())
    max_db = max((int(r["db_kb"]) for r in db_rows), default=0)
    max_wal = max((int(r["wal_kb"]) for r in db_rows), default=0)
    print(f"  retention {retention}; samples over the bound: {len(over_retention)} {over_retention[:3]}; "
          f"max database {max_db} KiB, max WAL {max_wal} KiB; samples without a database reading: {missing_db}")
    by_hour = collections.defaultdict(list)
    for r in db_rows:
        by_hour[(int(r["ts"]) - start) // 3600].append(r)
    print("  hour   db_kb  wal_kb  revisions  kept   audit  sessions")
    for h in sorted(by_hour):
        x = by_hour[h][-1]
        print(f"  {h:>4} {x['db_kb']:>7} {x['wal_kb']:>7} {x['revisions']:>10} {x['revisions_kept']:>5} {x['audit']:>7} {x['sessions']:>9}")
    poll_stats = json.load(open(path("mgmt.json"))) if os.path.exists(path("mgmt.json")) else {}
    poll_unexpected = []
    for line in open(path("mgmt-events.log")) if os.path.exists(path("mgmt-events.log")) else []:
        t = float(line.split(" ", 1)[0])
        if not any(k == "upgrade" and a - 1 <= t <= b + 30 for a, b, k in disruptions):
            poll_unexpected.append(line.strip())
    answered = sum(v for k, v in poll_stats.items() if re.search(r" (200|304)$", k))
    print(f"  console polling: {answered:,} answered, {poll_stats.get('errors', 0)} failed "
          f"({len(poll_unexpected)} outside an upgrade), {poll_stats.get('logins', 0)} sign-ins, "
          f"{poll_stats.get('session_ended', 0)} ended sessions; {dict(sorted(poll_stats.items()))}")
    for line in poll_unexpected[:10]:
        print("   ", line)
    file_changes = sum(1 for o in ops if o["kind"] == "file")
    external = dict((s, n) for s, n in final.get("revisions_by_source", [])).get("external", 0)
    mgmt = {
        "every change applied": bool(ops) and not bad_ops and {o["kind"] for o in ops} == {"file", "api", "cli", "rollback"},
        "every operation active": bool(final) and not final["operations_not_active"]
            and all(s == "active" for _, s, _ in final["operations_by_kind_state"]),
        "every file edit recorded": external == file_changes,
        "management storage bounded": bool(db_rows) and not over_retention and max_db <= DB_LIMIT_KB
            and max_wal <= WAL_LIMIT_KB and final.get("integrity_check") == "ok",
        "console polling": answered > 0 and not poll_unexpected,
    }
    print(f"  file edits {file_changes}, external revisions {external}")
elif re.search(r"\bretention=", events[0][1]):
    # A run with management on that recorded no change at all.
    mgmt = {"every change applied": False}

# Plugins: bots, rate_limit, block_exploits, and CrowdSec (LAPI + AppSec).
plugins = json.load(open(path("plugins.json"))) if os.path.exists(path("plugins.json")) else None
crowdsec_mock = json.load(open(path("crowdsec-mock.json"))) if os.path.exists(path("crowdsec-mock.json")) else {}
metrics_final = {}
if os.path.exists(path("metrics-final.prom")):
    for line in open(path("metrics-final.prom"), errors="replace"):
        line = line.strip()
        if not line or line.startswith("#") or " " not in line:
            continue
        k, v = line.rsplit(" ", 1)
        try:
            metrics_final[k] = float(v)
        except ValueError:
            pass

def prom_sum(prefix, must_have=()):
    total = 0.0
    for k, v in metrics_final.items():
        if k == prefix or k.startswith(prefix + "{"):
            if all(tag in k for tag in must_have):
                total += v
    return total

plugin_checks = None
plugins_unexpected = []
if plugins is not None:
    handover_tolerant = ("crowdsec.", "rate_limit.block_for")
    for line in open(path("plugins-events.log")) if os.path.exists(path("plugins-events.log")) else []:
        t = float(line.split(" ", 1)[0])
        in_upgrade = any(k == "upgrade" and a - 1 <= t <= b + 5 for a, b, k in disruptions)
        shutdown_error = any(
            s in line
            for s in (
                "ConnectionError:",
                "ConnectionResetError:",
                "ConnectionRefusedError:",
                "RemoteDisconnected:",
                "IncompleteRead:",
                "TimeoutError:",
                "BrokenPipeError:",
                "SSLError:",
                "BadStatusLine:",
                "URLError:",
                "OSError:",
            )
        )
        transient_handover = any(p in line for p in handover_tolerant)
        if not (in_upgrade and (shutdown_error or transient_handover)):
            plugins_unexpected.append(line.strip())
    print(f"\nPlugins: {plugins.get('cycles', 0)} cycles, {plugins.get('errors', 0)} errors "
          f"({len(plugins_unexpected)} unexpected); "
          f"bots(allow={plugins.get('bots_browser_allow', 0)}/{plugins.get('bots_ai_assistants_allow', 0)}, "
          f"log={plugins.get('bots_seo_log', 0)}, "
          f"block=ai:{plugins.get('bots_ai_training_block', 0)}/scripts:{plugins.get('bots_scripts_block', 0)}/"
          f"no_ua:{plugins.get('bots_no_ua_block', 0)}/fake:{plugins.get('bots_fake_search_block', 0)}); "
          f"exploits(ok={plugins.get('exploits_benign_allow', 0)}, log={plugins.get('exploits_log_allow', 0)}, "
          f"block=trav:{plugins.get('exploits_traversal_block', 0)}/sqli:{plugins.get('exploits_sqli_block', 0)}/"
          f"xss:{plugins.get('exploits_xss_block', 0)}/rce:{plugins.get('exploits_rce_block', 0)}/"
          f"dot:{plugins.get('exploits_dotfiles_block', 0)}); "
          f"rate_limit(bursts={plugins.get('rl_bursts', 0)}, 200={plugins.get('rl_200', 0)}, "
          f"429={plugins.get('rl_429', 0)}, block_for={plugins.get('rl_block_for_ok', 0)}, "
          f"recov={plugins.get('rl_recovery_ok', 0)}, log={plugins.get('rl_log_200', 0)}); "
          f"crowdsec(ip={plugins.get('crowdsec_static_ip_block', 0)}, range={plugins.get('crowdsec_range_block', 0)}, "
          f"dyn_ban={plugins.get('crowdsec_dynamic_ban_ok', 0)}, dyn_unban={plugins.get('crowdsec_dynamic_unban_ok', 0)}, "
          f"wl={plugins.get('crowdsec_whitelist_ok', 0)}, "
          f"appsec=get:{plugins.get('appsec_get_allow', 0)}/{plugins.get('appsec_get_block', 0)} "
          f"post:{plugins.get('appsec_post_allow', 0)}/{plugins.get('appsec_post_block', 0)})")
    if crowdsec_mock:
        print(f"  CrowdSec mock: {crowdsec_mock}")
    for line in plugins_unexpected[:10]:
        print("   ", line)

    has_metrics = bool(metrics_final)
    bots_metrics_ok = (not has_metrics) or (
        prom_sum("conduit_bots_requests_total", ('kind="ai_training"', 'action="block"')) > 0
        and prom_sum("conduit_bots_requests_total", ('kind="ai_assistants"', 'action="allow"')) > 0
        and prom_sum("conduit_bots_requests_total", ('kind="seo"', 'action="log"')) > 0
        and prom_sum("conduit_bots_requests_total", ('kind="scripts"', 'action="block"')) > 0
        and prom_sum("conduit_bots_requests_total", ('kind="no_user_agent"', 'action="block"')) > 0
        and prom_sum("conduit_bots_requests_total", ('kind="search_engines"', 'action="fake"')) > 0
    )
    rl_metrics_ok = (not has_metrics) or (
        prom_sum("conduit_limit_refused_total", ('site="sec"', 'limit="rate_limit"')) > 0
        and prom_sum("conduit_limit_logged_total", ('site="sec-log"', 'limit="rate_limit"')) > 0
    )
    exploits_metrics_ok = (not has_metrics) or (
        prom_sum("conduit_block_exploits_total", ('site="sec"', 'action="block"')) > 0
        and prom_sum("conduit_block_exploits_total", ('site="sec-log"', 'action="log"')) > 0
    )
    cs_metrics_ok = (not has_metrics) or (
        prom_sum("conduit_crowdsec_pulls_total", ('result="failure"',)) == 0
        and prom_sum("conduit_crowdsec_pulls_total", ('result="success"',)) > 0
        and prom_sum("conduit_crowdsec_blocked_total", ('by="crowdsec"',)) > 0
        and prom_sum("conduit_crowdsec_blocked_total", ('by="appsec"',)) > 0
        and prom_sum("conduit_crowdsec_appsec_requests_total", ('result="error"',)) == 0
        and prom_sum("conduit_crowdsec_appsec_requests_total", ('result="allow"',)) > 0
        and prom_sum("conduit_crowdsec_appsec_requests_total", ('result="block"',)) > 0
    )
    plugin_checks = {
        "plugins harness clean": bool(plugins.get("completed")) and not plugins_unexpected,
        "bots plugin exercised": (
            plugins.get("bots_browser_allow", 0) > 0
            and plugins.get("bots_ai_training_block", 0) > 0
            and plugins.get("bots_ai_assistants_allow", 0) > 0
            and plugins.get("bots_seo_log", 0) > 0
            and plugins.get("bots_scripts_block", 0) > 0
            and plugins.get("bots_no_ua_block", 0) > 0
            and plugins.get("bots_fake_search_block", 0) > 0
            and plugins.get("web_bots_block", 0) > 0
            and bots_metrics_ok
        ),
        "rate_limit plugin exercised": (
            plugins.get("rl_200", 0) > 0
            and plugins.get("rl_429", 0) > 0
            and plugins.get("rl_missing_retry_after", 0) == 0
            and plugins.get("rl_block_for_ok", 0) > 0
            and plugins.get("rl_recovery_ok", 0) > 0
            and plugins.get("rl_log_200", 0) > 0
            and rl_metrics_ok
        ),
        "block_exploits plugin exercised": (
            plugins.get("exploits_benign_allow", 0) > 0
            and plugins.get("exploits_traversal_block", 0) > 0
            and plugins.get("exploits_sqli_block", 0) > 0
            and plugins.get("exploits_xss_block", 0) > 0
            and plugins.get("exploits_rce_block", 0) > 0
            and plugins.get("exploits_dotfiles_block", 0) > 0
            and plugins.get("exploits_log_allow", 0) > 0
            and plugins.get("web_exploits_block", 0) > 0
            and exploits_metrics_ok
        ),
        "crowdsec bouncer and appsec exercised": (
            plugins.get("crowdsec_static_ip_block", 0) > 0
            and plugins.get("crowdsec_range_block", 0) > 0
            and plugins.get("crowdsec_clean_allow", 0) > 0
            and plugins.get("web_crowdsec_block", 0) > 0
            and plugins.get("appsec_get_allow", 0) > 0
            and plugins.get("appsec_get_block", 0) > 0
            and plugins.get("appsec_post_allow", 0) > 0
            and plugins.get("appsec_post_block", 0) > 0
            and plugins.get("crowdsec_decisions_api_ok", 0) > 0
            and plugins.get("crowdsec_dynamic_ban_ok", 0) > 0
            and plugins.get("crowdsec_dynamic_unban_ok", 0) > 0
            and plugins.get("crowdsec_whitelist_ok", 0) > 0
            and crowdsec_mock.get("lapi_auth_errors", 0) == 0
            and crowdsec_mock.get("appsec_auth_errors", 0) == 0
            and crowdsec_mock.get("stream_startup_pulls", 0) >= 1
            and crowdsec_mock.get("stream_delta_pulls", 0) > 0
            and cs_metrics_ok
        ),
    }

if "--strict" in sys.argv[2:]:
    checks = {
        "end marker": any(w == "end" for _, w in events),
        "no abort": not any(w.startswith("abort") for _, w in events),
        "no panic/dead process": not panics and dead == 0,
        "log dropped/reuse lost counters": all(int(r["log_dropped"]) == 0 and int(r["reuse_lost"]) == 0 for r in rows),
        "all eight load streams": {"h1", "big", "post", "tls", "h2", "churn", "h2c", "h2tls"} <= set(streams),
        "readable load results": unreadable_oha == 0,
        "load failures attributed to disruptions": not unexplained_windows,
        "WebSocket behavior": ws_unexplained_count == 0 and ws_short_errors == 0,
        "gRPC completed and framed replies verified": bool(grpc and grpc.get("completed") and grpc["rpcs"] > 0 and grpc["large_messages"] > 0 and grpc["early_responses"] == grpc["rpcs"]),
        "gRPC failures restricted to upgrade shutdown": not grpc_unexpected,
        "gRPC origin protocol integrity": bool(origin and origin["protocol_errors"] == 0),
        "HTTP2 protocol probes": bool(probes) and not bad_probes,
        "certificate rotation observed": len(fingerprints) >= 2,
        **(mgmt or {}),
        **(plugin_checks or {}),
    }
    result = {"passed": all(checks.values()), "checks": checks,
              "requests": total_req, "grpc": grpc, "origin": origin,
              "protocol_probe_count": len(probes), "certificate_fingerprints": len(fingerprints)}
    with open(path("checks.json"), "w") as f:
        json.dump(result, f, indent=2)
    print("\nStrict checks:", checks)
    if not result["passed"]:
        sys.exit(1)
