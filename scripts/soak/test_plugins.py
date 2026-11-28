"""Focused mock-server and report regressions for scripts/soak/plugins.py."""
import importlib.util
import json
from pathlib import Path
import socket
import subprocess
import sys
import tempfile
import threading
import time
import unittest
import urllib.error
import urllib.request

spec = importlib.util.spec_from_file_location("soak_plugins", Path(__file__).with_name("plugins.py"))
plugins = importlib.util.module_from_spec(spec)
spec.loader.exec_module(plugins)


def free_port():
    with socket.socket() as s:
        s.bind(("127.0.0.1", 0))
        return s.getsockname()[1]


def http_json(method, url, headers=None, body=None):
    data = json.dumps(body).encode() if isinstance(body, (dict, list)) else body
    req = urllib.request.Request(url, data=data, headers=headers or {}, method=method)
    try:
        with urllib.request.urlopen(req, timeout=3) as r:
            raw = r.read()
            return r.status, json.loads(raw) if raw else None
    except urllib.error.HTTPError as e:
        raw = e.read()
        code = e.code
        e.close()
        return code, json.loads(raw) if raw else None


class MockServersTest(unittest.TestCase):
    def setUp(self):
        self.state = plugins.MockState()
        self.lapi_srv = plugins.http.server.ThreadingHTTPServer(
            ("127.0.0.1", 0), plugins.make_lapi_handler(self.state)
        )
        self.appsec_srv = plugins.http.server.ThreadingHTTPServer(
            ("127.0.0.1", 0), plugins.make_appsec_handler(self.state)
        )
        self.lapi_port = self.lapi_srv.server_port
        self.appsec_port = self.appsec_srv.server_port
        self.threads = [
            threading.Thread(target=self.lapi_srv.serve_forever, daemon=True),
            threading.Thread(target=self.appsec_srv.serve_forever, daemon=True),
        ]
        for t in self.threads:
            t.start()

    def tearDown(self):
        self.lapi_srv.shutdown()
        self.appsec_srv.shutdown()
        self.lapi_srv.server_close()
        self.appsec_srv.server_close()

    def test_lapi_stream_ban_unban_deltas(self):
        lapi = f"http://127.0.0.1:{self.lapi_port}"
        st, _ = http_json("GET", f"{lapi}/v1/decisions/stream?startup=true", {"X-Api-Key": "wrong"})
        self.assertEqual(st, 403)

        st, body = http_json("GET", f"{lapi}/v1/decisions/stream?startup=true", {"X-Api-Key": plugins.BOUNCER_KEY})
        self.assertEqual(st, 200)
        self.assertEqual(len(body["new"]), 2)

        st, login = http_json(
            "POST",
            f"{lapi}/v1/watchers/login",
            {"Content-Type": "application/json"},
            {"machine_id": plugins.ADMIN_LOGIN, "password": plugins.ADMIN_PASS},
        )
        self.assertEqual(st, 200)
        auth = {"Authorization": f"Bearer {login['token']}", "Content-Type": "application/json"}

        st, _ = http_json(
            "POST",
            f"{lapi}/v1/alerts",
            auth,
            [{"decisions": [{"scope": "Ip", "value": "198.51.100.77", "type": "ban", "duration": "10m"}]}],
        )
        self.assertEqual(st, 201)

        st, delta = http_json("GET", f"{lapi}/v1/decisions/stream?startup=false", {"X-Api-Key": plugins.BOUNCER_KEY})
        self.assertEqual(st, 200)
        self.assertEqual([d["value"] for d in delta["new"]], ["198.51.100.77"])
        self.assertEqual(delta["deleted"], [])

        st, dresp = http_json("DELETE", f"{lapi}/v1/decisions?ip=198.51.100.77", auth)
        self.assertEqual(st, 200)
        self.assertEqual(dresp["nbDeleted"], "1")

        st, delta2 = http_json("GET", f"{lapi}/v1/decisions/stream?startup=false", {"X-Api-Key": plugins.BOUNCER_KEY})
        self.assertEqual(st, 200)
        self.assertEqual(delta2["new"], [])
        self.assertEqual([d["value"] for d in delta2["deleted"]], ["198.51.100.77"])

        # A second overlapping worker polling immediately during upgrade must also see the delete.
        st, delta_overlap = http_json("GET", f"{lapi}/v1/decisions/stream?startup=false", {"X-Api-Key": plugins.BOUNCER_KEY})
        self.assertEqual(st, 200)
        self.assertEqual([d["value"] for d in delta_overlap["deleted"]], ["198.51.100.77"])

        self.state.delta_ttl = 0.0
        st, delta_expired = http_json("GET", f"{lapi}/v1/decisions/stream?startup=false", {"X-Api-Key": plugins.BOUNCER_KEY})
        self.assertEqual(st, 200)
        self.assertEqual(delta_expired, {"new": [], "deleted": []})

    def test_appsec_verdicts(self):
        url = f"http://127.0.0.1:{self.appsec_port}/"
        st, _ = http_json("GET", url, {"X-CrowdSec-AppSec-Api-Key": "wrong", "X-CrowdSec-AppSec-Uri": "/sec/ok"})
        self.assertEqual(st, 401)

        st, _ = http_json("GET", url, {"X-CrowdSec-AppSec-Api-Key": plugins.BOUNCER_KEY, "X-CrowdSec-AppSec-Uri": "/sec/ok"})
        self.assertEqual(st, 200)

        st, _ = http_json("GET", url, {"X-CrowdSec-AppSec-Api-Key": plugins.BOUNCER_KEY, "X-CrowdSec-AppSec-Uri": "/sec/appsec-block"})
        self.assertEqual(st, 403)

        st, _ = http_json(
            "POST",
            url,
            {"X-CrowdSec-AppSec-Api-Key": plugins.BOUNCER_KEY, "X-CrowdSec-AppSec-Uri": "/sec/post"},
            b"note=CONDUIT-APPSEC-DENY",
        )
        self.assertEqual(st, 403)


class ReportStrictPluginTest(unittest.TestCase):
    def test_report_accepts_plugins_and_flags_regression(self):
        now = int(time.time())
        with tempfile.TemporaryDirectory() as d:
            out = Path(d)
            (out / "oha").mkdir()
            for name in ("h1", "big", "post", "tls", "h2", "churn", "h2c", "h2tls"):
                (out / "oha" / f"{name}-{now}.json").write_text(
                    json.dumps({"summary": {"total": 10}, "statusCodeDistribution": {"200": 10}, "errorDistribution": {}, "latencyPercentiles": {"p99": 0.001}})
                )
            (out / "events.log").write_text(
                f"{now} start target_seconds=60 pid=100 hours=24 upgrade_at= sha256=deadbeef\n{now+60} end\n"
            )
            (out / "samples.csv").write_text(
                "ts,pid,rss_kb,fds,threads,cpu_ticks,upstream_conns,ws_conns,client_conns,time_wait,log_dropped,reuse_lost\n"
                f"{now},100,10000,20,4,10,1,0,1,0,0,0\n"
            )
            (out / "conduit-stderr.log").write_text("")
            (out / "grpc.json").write_text(json.dumps({"completed": True, "rpcs": 1, "large_messages": 1, "early_responses": 1}))
            (out / "grpc-events.log").write_text("")
            (out / "grpc-origin.json").write_text(json.dumps({"protocol_errors": 0}))
            (out / "protocol.csv").write_text(f"ts,h2c,h2tls,cert_sha256\n{now},HTTP/2.0,HTTP/2.0,{'a'*64}\n{now+1},HTTP/2.0,HTTP/2.0,{'b'*64}\n")
            (out / "plugins.json").write_text(json.dumps({
                "completed": True, "cycles": 5, "errors": 0,
                "bots_browser_allow": 5, "bots_ai_training_block": 5, "bots_ai_assistants_allow": 5,
                "bots_seo_log": 5, "bots_scripts_block": 5, "bots_no_ua_block": 5,
                "bots_fake_search_block": 5, "web_bots_block": 5,
                "rl_bursts": 5, "rl_200": 20, "rl_429": 25, "rl_missing_retry_after": 0,
                "rl_block_for_ok": 5, "rl_recovery_ok": 1, "rl_log_200": 30,
                "exploits_benign_allow": 5, "exploits_traversal_block": 5, "exploits_sqli_block": 5,
                "exploits_xss_block": 5, "exploits_rce_block": 5, "exploits_dotfiles_block": 5,
                "exploits_log_allow": 5, "web_exploits_block": 5,
                "crowdsec_static_ip_block": 5, "crowdsec_range_block": 5, "crowdsec_clean_allow": 5,
                "web_crowdsec_block": 5, "appsec_get_allow": 5, "appsec_get_block": 5,
                "appsec_post_allow": 5, "appsec_post_block": 5,
                "crowdsec_decisions_api_ok": 1, "crowdsec_dynamic_ban_ok": 1,
                "crowdsec_dynamic_unban_ok": 1, "crowdsec_whitelist_ok": 1,
            }))
            (out / "plugins-events.log").write_text("")
            (out / "crowdsec-mock.json").write_text(json.dumps({
                "lapi_auth_errors": 0, "appsec_auth_errors": 0,
                "stream_startup_pulls": 1, "stream_delta_pulls": 10,
            }))
            (out / "metrics-final.prom").write_text("\n".join([
                'conduit_bots_requests_total{action="block",kind="ai_training",site="sec"} 5',
                'conduit_bots_requests_total{action="allow",kind="ai_assistants",site="sec"} 5',
                'conduit_bots_requests_total{action="log",kind="seo",site="sec"} 5',
                'conduit_bots_requests_total{action="block",kind="scripts",site="sec"} 5',
                'conduit_bots_requests_total{action="block",kind="no_user_agent",site="sec"} 5',
                'conduit_bots_requests_total{action="fake",kind="search_engines",site="sec"} 5',
                'conduit_limit_refused_total{limit="rate_limit",site="sec"} 30',
                'conduit_limit_logged_total{limit="rate_limit",site="sec-log"} 30',
                'conduit_block_exploits_total{action="block",category="sqli",site="sec"} 5',
                'conduit_block_exploits_total{action="log",category="sqli",site="sec-log"} 5',
                'conduit_crowdsec_pulls_total{result="failure"} 0',
                'conduit_crowdsec_pulls_total{result="success"} 5',
                'conduit_crowdsec_blocked_total{by="crowdsec"} 10',
                'conduit_crowdsec_blocked_total{by="appsec"} 10',
                'conduit_crowdsec_appsec_requests_total{result="error"} 0',
                'conduit_crowdsec_appsec_requests_total{result="allow"} 10',
                'conduit_crowdsec_appsec_requests_total{result="block"} 10',
            ]) + "\n")
            report_py = str(Path(__file__).with_name("report.py"))
            res = subprocess.run([sys.executable, "-I", report_py, str(out), "--strict"], capture_output=True, text=True)
            self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
            result = json.loads((out / "checks.json").read_text())
            self.assertTrue(result["passed"])
            checks = result["checks"]
            self.assertTrue(checks["bots plugin exercised"])
            self.assertTrue(checks["rate_limit plugin exercised"])
            self.assertTrue(checks["block_exploits plugin exercised"])
            self.assertTrue(checks["crowdsec bouncer and appsec exercised"])

            (out / "plugins-events.log").write_text(f"{now+10}.0 WRONG_STATUS bots.ai_training: expected=403 got=200\n")
            res2 = subprocess.run([sys.executable, "-I", report_py, str(out), "--strict"], capture_output=True, text=True)
            self.assertNotEqual(res2.returncode, 0)


if __name__ == "__main__":
    unittest.main()
