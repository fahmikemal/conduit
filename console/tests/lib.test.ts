// Unit tests of the console's pure logic: `bun test` in console/.
import { describe, expect, test } from "bun:test";
import { parse, yamlPath } from "../src/lib/diff";
import { changedLines, markerLines, matches, merge3 } from "../src/lib/linediff";
import { fromInput, getIn, plan, toInput, type Field, type Section } from "../src/lib/form";
import { bytesParts, setting, span, when } from "../src/lib/format";
import { attention, backendState, balanceLabel, certLabel, healthCount, poolHealth, poolSummary, protocolLabel } from "../src/lib/health";
import type { Backend, ConfigState, Pool, Status } from "../src/lib/types";
import { lastValue, trendGeometry } from "../src/lib/trend";
import { pageList, paged } from "../src/lib/paging";

describe("yamlPath", () => {
  const doc = ["server:", "  threads: 2", "upstreams:", "  web:", "    backends:", "      - http://10.0.0.10:3000", "      - http://10.0.0.11:3000", "    retries: 1", "crowdsec:", "  api_key: x"];
  test("nested keys and list items", () => {
    expect(yamlPath(doc, 1)).toBe("server.threads");
    expect(yamlPath(doc, 6)).toBe("upstreams.web.backends");
    expect(yamlPath(doc, 7)).toBe("upstreams.web.retries");
    expect(yamlPath(doc, 9)).toBe("crowdsec.api_key");
    expect(yamlPath(doc, 0)).toBe("server");
  });
  test("comments and blank lines are skipped", () => {
    expect(yamlPath(["a:", "", "  # note", "  b: 1"], 3)).toBe("a.b");
  });
});

describe("parse", () => {
  const diff = ["--- revision 11", "+++ revision 12", "@@ -2,3 +2,3 @@", " a: 1", "-b: 2", "+b: 3", " c: 4", "\\ No newline at end of file", ""].join("\n");
  test("lines, numbers and counts", () => {
    const p = parse(diff, "x: 0\na: 1\nb: 3\nc: 4");
    expect(p.added).toBe(1);
    expect(p.removed).toBe(1);
    expect(p.lines.map((l) => l.kind)).toEqual(["hunk", "ctx", "del", "add", "ctx"]);
    expect(p.lines[0]?.text).toBe("b");
    expect(p.lines[2]?.n).toBe(3);
    expect(p.lines[3]?.n).toBe(3);
    expect(p.lines[4]?.n).toBe(4);
  });
  test("empty and missing diffs", () => {
    expect(parse("").lines).toEqual([]);
    expect(parse(null).added).toBe(0);
  });
});

describe("changedLines", () => {
  const base = ["a", "b", "c", "d", "e"];
  test("no change", () => expect([...changedLines(base, base)]).toEqual([]));
  test("one edit", () => expect([...changedLines(base, ["a", "b", "X", "d", "e"])]).toEqual([2]));
  test("insert and delete elsewhere", () => {
    expect([...changedLines(base, ["a", "N", "b", "c", "e"])].sort()).toEqual([1]);
  });
  test("two separate edits stay separate", () => {
    expect([...changedLines(base, ["A", "b", "c", "d", "E"])].sort()).toEqual([0, 4]);
  });
  test("everything new", () => expect([...changedLines([], ["x", "y"])]).toEqual([0, 1]));
  test("large documents finish", () => {
    const big = Array.from({ length: 20000 }, (_, i) => `k${i}: ${i}`);
    const next = big.map((l, i) => (i % 997 === 0 ? l + " # changed" : l));
    const c = changedLines(big, next);
    expect(c.size).toBe(Math.ceil(20000 / 997));
  });
});

describe("merge3", () => {
  const base = ["server:", "  threads: 2", "cache:", "  max_size: 64m", "  max_object_size: 8m", "upstreams:", "  web:", "    retries: 1"];
  const set = (lines: string[], i: number, v: string) => lines.map((l, k) => (k === i ? v : l));
  test("matches are ordered pairs of equal lines", () => {
    const m = matches(["a", "b", "c"], ["a", "x", "c"]);
    expect(m).toEqual([[0, 0], [2, 2]]);
  });
  test("separate changes are combined", () => {
    const mine = set(base, 4, "  max_object_size: 16m");
    const theirs = set(base, 7, "    retries: 2");
    const m = merge3(base, mine, theirs, "revision 9");
    expect(m.conflicts).toEqual([]);
    expect(m.lines).toEqual(set(mine, 7, "    retries: 2"));
  });
  test("insertions on both sides in different places", () => {
    const mine = [...base.slice(0, 2), "  shutdown_grace: 1s", ...base.slice(2)];
    const theirs = [...base, "    passive: { failures: 3 }"];
    const m = merge3(base, mine, theirs, "revision 9");
    expect(m.conflicts).toEqual([]);
    expect(m.lines).toEqual([...mine, "    passive: { failures: 3 }"]);
  });
  test("the same change on both sides is not a conflict", () => {
    const both = set(base, 1, "  threads: 4");
    expect(merge3(base, both, both, "revision 9")).toEqual({ lines: both, conflicts: [] });
  });
  test("different changes to one line are marked, keeping both", () => {
    const mine = set(base, 4, "  max_object_size: 16m");
    const theirs = set(base, 4, "  max_object_size: 32m");
    const m = merge3(base, mine, theirs, "revision 9");
    expect(m.conflicts).toEqual([4]);
    expect(m.lines.slice(4, 9)).toEqual(["<<<<<<< your draft", "  max_object_size: 16m", "=======", "  max_object_size: 32m", ">>>>>>> revision 9"]);
    expect(m.lines.slice(9)).toEqual(base.slice(5));
    expect(markerLines(m.lines)).toEqual([4, 6, 8]);
  });
  test("adjacent changes are a conflict too", () => {
    const m = merge3(base, set(base, 3, "  max_size: 1g"), set(base, 4, "  max_object_size: 1m"), "revision 9");
    expect(m.conflicts.length).toBe(1);
  });
  test("a line one side deleted and the other changed is a conflict", () => {
    const mine = base.filter((_, i) => i !== 7);
    const m = merge3(base, mine, set(base, 7, "    retries: 3"), "revision 9");
    expect(m.conflicts.length).toBe(1);
    expect(m.lines).toContain("    retries: 3");
  });
  test("unchanged draft takes the newer revision as is", () => {
    const theirs = set(base, 1, "  threads: 8");
    expect(merge3(base, base, theirs, "revision 9")).toEqual({ lines: theirs, conflicts: [] });
  });
  test("markers only count at the start of a line", () => {
    expect(markerLines(["a: '<<<<<<< x'", "=======", "  ======="])).toEqual([1]);
  });
});

describe("form", () => {
  const field = (key: string, type: Field["type"], extra: Partial<Field> = {}): Field => ({ key, label: key, type, help: "", default: null, choices: [], required: false, example: "", ...extra });
  const site: Section = {
    id: "site", title: "Site", list: "sites", item: "sites[id={id}]", elsewhere: [],
    fields: [field("id", "text", { required: true }), field("hosts", "list", { required: true }), field("hsts", "text"), field("max_body_size", "size"), field("upgrade", "enum", { choices: ["websocket", "any", "off"] }), field("cache.default_ttl", "duration")],
  };
  const stored = { id: "app", hosts: ["app.example.com"], upstream: "web", hsts: "max-age=1", cache: { default_ttl: "10m" }, future: "kept" };
  const inputs = (o: unknown) => Object.fromEntries(site.fields.map((f) => [f.key, toInput(f, (f.key.split(".") as string[]).reduce<any>((v, k) => v?.[k], o))]));
  test("an untouched form is no edit", () => expect(plan(site, stored, inputs(stored)).ops).toEqual([]));
  test("changed, cleared and new fields", () => {
    const i = { ...inputs(stored), hsts: "", max_body_size: "10M", "cache.default_ttl": "1h", hosts: "app.example.com\n*.app.example.com" };
    expect(plan(site, stored, i).ops).toEqual([
      { op: "set", path: "sites[id=app].hosts", value: ["app.example.com", "*.app.example.com"] },
      { op: "set", path: "sites[id=app].max_body_size", value: "10m" },
      { op: "set", path: "sites[id=app].cache.default_ttl", value: "1h" },
      // Removes after the sets.
      { op: "remove", path: "sites[id=app].hsts" },
    ]);
  });
  test("errors stop the plan", () => {
    const p = plan(site, stored, { ...inputs(stored), max_body_size: "lots", upgrade: "sometimes", hosts: "" });
    expect(p.ops).toEqual([]);
    expect(Object.keys(p.errors).sort()).toEqual(["hosts", "max_body_size", "upgrade"]);
  });
  test("a new item is appended whole, nested keys as maps", () => {
    const p = plan(site, null, { id: "shop", hosts: "shop.test", "cache.default_ttl": "5m" });
    expect(p.ops).toEqual([{ op: "append", path: "sites", value: { id: "shop", hosts: ["shop.test"], cache: { default_ttl: "5m" } } }]);
  });
  test("backends with weights", () => {
    const f = field("backends", "backends");
    expect(toInput(f, ["http://a:1", { url: "http://b:2", weight: 3 }, { url: "http://c:3", weight: 1 }])).toBe("http://a:1\nhttp://b:2 weight=3\nhttp://c:3");
    expect(fromInput(f, "http://a:1\nhttp://b:2 weight=3").value).toEqual(["http://a:1", { url: "http://b:2", weight: 3 }]);
    expect(fromInput(f, "a:1").error).toContain("not a backend");
  });
  test("cache: a switch and its settings make one value", () => {
    const sec: Section = { ...site, fields: [field("id", "text", { required: true }), field("hosts", "list", { required: true }), field("cache", "switch"), field("cache.default_ttl", "duration"), field("cache.match", "match")] };
    const ins = (o: unknown) => Object.fromEntries(sec.fields.map((f) => [f.key, toInput(f, getIn(o, f.key))]));
    const on = { id: "app", hosts: ["a.test"], cache: true };
    expect(ins(on).cache).toBe("true");
    expect(plan(sec, on, ins(on)).ops).toEqual([]);
    // Settings on a `cache: true` replace it with a map; clearing them goes back to true.
    expect(plan(sec, on, { ...ins(on), "cache.default_ttl": "5m" }).ops).toEqual([{ op: "set", path: "sites[id=app].cache", value: { default_ttl: "5m" } }]);
    const set = { id: "app", hosts: ["a.test"], cache: { default_ttl: "5m", future: 1 } };
    expect(plan(sec, set, { ...ins(set), "cache.default_ttl": "" }).ops).toEqual([{ op: "set", path: "sites[id=app].cache", value: { future: 1 } }]);
    // Off removes it whatever its settings said.
    expect(plan(sec, set, { ...ins(set), cache: "" }).ops).toEqual([{ op: "remove", path: "sites[id=app].cache" }]);
    const off = { id: "app", hosts: ["a.test"] };
    expect(plan(sec, off, { ...ins(off), cache: "true" }).ops).toEqual([{ op: "set", path: "sites[id=app].cache", value: true }]);
    expect(plan(sec, off, { ...ins(off), "cache.default_ttl": "5m" }).ops).toEqual([]);
    expect(plan(sec, null, { id: "s", hosts: "s.test", cache: "true", "cache.match": JSON.stringify({ path: { prefix: "/static" } }) }).ops).toEqual([
      { op: "append", path: "sites", value: { id: "s", hosts: ["s.test"], cache: { match: { path: { prefix: "/static" } } } } },
    ]);
  });
  test("structured fields: whole values, empty is absent, key order is no change", () => {
    const sec: Section = { ...site, fields: [field("id", "text", { required: true }), field("hosts", "list", { required: true }), field("plugins", "plugins"), field("real_ip", "real_ip"), field("files", "files")] };
    const ins = (o: unknown) => Object.fromEntries(sec.fields.map((f) => [f.key, toInput(f, getIn(o, f.key))]));
    const stored = { id: "app", hosts: ["a.test"], plugins: [{ rate_limit: { requests: 10, per: "1s" } }], real_ip: false };
    expect(ins(stored).real_ip).toBe("false");
    expect(plan(sec, stored, ins(stored)).ops).toEqual([]);
    expect(plan(sec, stored, { ...ins(stored), plugins: JSON.stringify([{ rate_limit: { per: "1s", requests: 10 } }]) }).ops).toEqual([]);
    expect(plan(sec, stored, { ...ins(stored), plugins: "[]", real_ip: "" }).ops).toEqual([
      { op: "remove", path: "sites[id=app].plugins" },
      { op: "remove", path: "sites[id=app].real_ip" },
    ]);
    expect(plan(sec, stored, { ...ins(stored), files: JSON.stringify({ root: "/srv" }) }).ops).toEqual([{ op: "set", path: "sites[id=app].files", value: { root: "/srv" } }]);
    expect(plan(sec, stored, { ...ins(stored), files: "{" }).errors.files).toBeTruthy();
  });
  test("a pool's health check switched off removes it whole", () => {
    const pool: Section = { id: "upstream", title: "Pool", map: "upstreams", item: "upstreams.{id}", elsewhere: [], fields: [field("backends", "backends", { required: true }), field("health_check.type", "enum", { choices: ["http", "tcp"] }), field("health_check.path", "text"), field("health_check.expect", "codes")] };
    const stored = { backends: ["http://a:1"], health_check: { type: "http", path: "/ready", expect: [200, 204] } };
    const ins = Object.fromEntries(pool.fields.map((f) => [f.key, toInput(f, getIn(stored, f.key))]));
    expect(ins["health_check.expect"]).toBe("200, 204");
    expect(plan(pool, stored, ins, "api").ops).toEqual([]);
    expect(plan(pool, stored, { ...ins, "health_check.type": "off" }, "api").ops).toEqual([{ op: "remove", path: "upstreams.api.health_check" }]);
    expect(plan(pool, null, { backends: "http://a:1", "health_check.type": "off", "health_check.path": "/x" }, "api").ops).toEqual([{ op: "set", path: "upstreams.api", value: { backends: ["http://a:1"] } }]);
    expect(plan(pool, stored, { ...ins, "health_check.expect": "200 299" }, "api").ops).toEqual([{ op: "set", path: "upstreams.api.health_check.expect", value: [200, 299] }]);
    expect(plan(pool, stored, { ...ins, "health_check.expect": "ok" }, "api").errors["health_check.expect"]).toBeTruthy();
  });
  test("a section that exists once: fields below its path, emptied maps and sections removed", () => {
    const tls: Section = { id: "tls", title: "TLS", single: "tls", item: "tls", elsewhere: [], fields: [field("default_cert", "cert"), field("acme.email", "text"), field("acme.directory", "text")] };
    const ins = (o: unknown) => Object.fromEntries(tls.fields.map((f) => [f.key, toInput(f, getIn(o, f.key))]));
    // Absent: the first value creates it.
    expect(plan(tls, null, { "acme.email": "a@b.c" }).ops).toEqual([{ op: "set", path: "tls.acme.email", value: "a@b.c" }]);
    const stored = { certs: [{ name: "w" }], acme: { email: "a@b.c" } };
    expect(plan(tls, stored, ins(stored)).ops).toEqual([]);
    // Clearing the only key of acme removes acme, not just the key (an empty acme is still on).
    expect(plan(tls, stored, { ...ins(stored), "acme.email": "" }).ops).toEqual([{ op: "remove", path: "tls.acme" }]);
    // Sets go first, so a map is never emptied on the way.
    expect(plan(tls, stored, { ...ins(stored), "acme.email": "", "acme.directory": "letsencrypt-staging" }).ops).toEqual([
      { op: "set", path: "tls.acme.directory", value: "letsencrypt-staging" },
      { op: "remove", path: "tls.acme.email" },
    ]);
    // Nothing left of a section the form owns entirely: the section goes.
    const cache: Section = { id: "cache", title: "Cache", single: "cache", item: "cache", elsewhere: [], fields: [field("max_size", "size"), field("lock_timeout", "duration")] };
    expect(plan(cache, { max_size: "128m", lock_timeout: "3s" }, { max_size: "", lock_timeout: "" }).ops).toEqual([{ op: "remove", path: "cache" }]);
    expect(plan(cache, { max_size: "128m" }, { max_size: "256M", lock_timeout: "" }).ops).toEqual([{ op: "set", path: "cache.max_size", value: "256m" }]);
  });
  test("a secret is never shown and an empty input keeps it", () => {
    const cs: Section = { id: "crowdsec", title: "CrowdSec", single: "crowdsec", item: "crowdsec", elsewhere: [], fields: [field("lapi_url", "text"), field("api_key", "secret")] };
    const stored = { lapi_url: "http://x:8080", api_key: "<redacted:1>" };
    expect(toInput(cs.fields[1]!, stored.api_key)).toBe("");
    expect(plan(cs, stored, { lapi_url: "http://x:8080", api_key: "" }).ops).toEqual([]);
    expect(plan(cs, stored, { lapi_url: "http://x:8080", api_key: "new" }).ops).toEqual([{ op: "set", path: "crowdsec.api_key", value: "new" }]);
  });
  test("a new pool is set under its name", () => {
    const pool: Section = { id: "upstream", title: "Pool", map: "upstreams", item: "upstreams.{id}", elsewhere: [], fields: [field("backends", "backends", { required: true }), field("retries", "int")] };
    expect(plan(pool, null, { backends: "http://a:1", retries: "2" }, "api").ops).toEqual([{ op: "set", path: "upstreams.api", value: { backends: ["http://a:1"], retries: 2 } }]);
    expect(plan(pool, null, { backends: "http://a:1" }, "bad name").errors.name).toBeTruthy();
    expect(plan(pool, { backends: ["http://a:1"], retries: 1 }, { backends: "http://a:1", retries: "3" }, "api").ops).toEqual([{ op: "set", path: "upstreams.api.retries", value: 3 }]);
  });
});

describe("format", () => {
  test("spans", () => {
    expect(span(4)).toBe("4 s");
    expect(span(1320)).toBe("22 min");
    expect(span(7 * 3600)).toBe("7 h");
    expect(span(12 * 86400 + 5)).toBe("12 d");
  });
  test("settings", () => {
    expect(setting(0.2)).toBe("200 ms");
    expect(setting(90)).toBe("90 s");
    expect(setting(600)).toBe("10 m");
    expect(setting(3600)).toBe("1 h");
  });
  test("bytes", () => {
    expect(bytesParts(43_201_331)).toEqual(["41.2", "MB"]);
    expect(bytesParts(64 * 1024 * 1024)).toEqual(["64", "MB"]);
    expect(bytesParts(2000 * 1024 * 1024)).toEqual(["2", "GB"]);
    expect(bytesParts(512)).toEqual(["512", "B"]);
  });
  test("when", () => {
    const now = new Date(2026, 10, 11, 15, 0);
    expect(when(new Date(2026, 10, 11, 14, 20), now)).toBe("today 14:20");
    expect(when(new Date(2026, 10, 10, 16, 20), now)).toBe("yesterday 16:20");
    expect(when(new Date(2026, 10, 2, 9, 30), now)).toBe("2 Nov 09:30");
    expect(when(new Date(2025, 1, 3, 9, 30), now)).toBe("3 Feb 2025");
  });
});

const backend = (o: Partial<Backend>): Backend => ({
  address: "10.0.0.10:3000",
  weight: 1,
  healthy: true,
  ejected: false,
  ejected_ms: 0,
  in_flight: 0,
  http_version: "1.1",
  tls: false,
  requests: 0,
  failures: 0,
  ...o,
});

describe("health", () => {
  test("backend states", () => {
    expect(backendState(backend({})).word).toBe("Healthy");
    expect(backendState(backend({ ejected: true })).tone).toBe("warn");
    expect(backendState(backend({ healthy: false, ejected: true })).tone).toBe("bad");
    // No health check: grey "Not checked", never green.
    expect(backendState(backend({ checked: false }))).toEqual({ tone: "off", word: "Not checked" });
    expect(backendState(backend({ checked: false, ejected: true })).tone).toBe("warn");
    expect(backendState(backend({ checked: true })).word).toBe("Healthy");
  });
  test("pool summary leaves unchecked backends out of healthy", () => {
    const pool = (backends: Backend[]) => ({ backends }) as Pool;
    const s = poolSummary([pool([backend({}), backend({ ejected: true })]), pool([backend({ checked: false }), backend({ checked: false })])]);
    expect(s).toEqual({ total: 4, ok: 1, warn: 1, bad: 0, off: 2 });
    expect(healthCount(s)).toBe("1 / 2 healthy · 2 not checked");
    expect(healthCount(poolSummary([pool([backend({ checked: false })])]))).toBe("1 not checked");
  });

  test("pool health says the worst state of its backends", () => {
    const pool = (backends: Backend[]) => ({ backends }) as Pool;
    expect(poolHealth(pool([]))).toEqual({ tone: "off", word: "No backends" });
    expect(poolHealth(pool([backend({}), backend({})]))).toEqual({ tone: "ok", word: "Healthy" });
    expect(poolHealth(pool([backend({ healthy: false }), backend({})]))).toEqual({ tone: "bad", word: "1 of 2 down" });
    expect(poolHealth(pool([backend({ healthy: false })]))).toEqual({ tone: "bad", word: "Down" });
    expect(poolHealth(pool([backend({ ejected: true }), backend({ healthy: false })])).tone).toBe("bad");
    expect(poolHealth(pool([backend({ ejected: true }), backend({})]))).toEqual({ tone: "warn", word: "1 of 2 ejected" });
    expect(poolHealth(pool([backend({ checked: false })]))).toEqual({ tone: "off", word: "Not checked" });
    expect(healthCount(poolSummary([pool([backend({})])]))).toBe("1 / 1 healthy");
  });
  test("labels", () => {
    const pool = { balance: "Hash", hash_key: "cookie:sid" } as Pool;
    expect(balanceLabel(pool)).toBe("hash · cookie sid");
    expect(balanceLabel({ ...pool, hash_key: null })).toBe("hash · client IP");
    expect(protocolLabel(backend({ http_version: "2" }))).toBe("HTTP/2");
    expect(protocolLabel(backend({ http_version: "auto", tls: true }))).toBe("auto → HTTP/2");
    expect(certLabel("acme:registry")).toBe("registry");
  });
  test("attention: failures first, ACME failure not doubled", () => {
    const s = {
      config: { path: "/etc/c.yaml", loaded: "", last_reload: { at: "", ok: true, error: null } },
      upstreams: [{ name: "web", backends: [backend({}), backend({ address: "10.0.0.11:3000", healthy: false })] }],
      certificates: [{ name: "acme:registry", names: ["registry.example.com"], issuer: null, not_before: "", not_after: "", expires_in_days: 9 }],
      acme: { directory: "", sites: [{ id: "registry", hosts: [], file: "", not_after: null, renew_at: null, last_error: "timeout", retry_at: null }] },
      crowdsec: null,
    } as unknown as Status;
    const c = { pending_restart: ["listen.https"], revision: 14, drift: null, in_sync: true } as unknown as ConfigState;
    const a = attention(s, c);
    expect(a.map((x) => x.key)).toEqual(["down:web:10.0.0.11:3000", "acme:registry", "restart:listen.https"]);
  });
});

describe("trendGeometry", () => {
  const ys = (seg: string) => seg.split(" ").map((p) => Number(p.split(",")[1]));
  test("the scale starts at zero: a steady value sits at its height, not in the middle", () => {
    const g = trendGeometry([50, 50, 50, 100], 120, 44)!;
    const y = ys(g.lines[0]);
    expect(y[3]).toBe(4); // the peak reaches the top
    expect(y[0]).toBe(44 - 0.5 * 40); // half the peak sits half way up
  });
  test("a wobble in a busy series stays small", () => {
    const g = trendGeometry([2650, 2660, 2655, 2652], 120, 44)!;
    const y = ys(g.lines[0]);
    expect(Math.max(...y) - Math.min(...y)).toBeLessThan(1);
  });
  test("a floor keeps a quiet series low, and all zeros lie on the baseline", () => {
    const quiet = trendGeometry([0, 0.02, 0, 0], 120, 44, 1)!;
    expect(Math.min(...ys(quiet.lines[0]))).toBeGreaterThan(43);
    const zero = trendGeometry([0, 0, 0], 120, 44)!;
    expect(new Set(ys(zero.lines[0]))).toEqual(new Set([44]));
  });
  test("gaps split the line and its area; fewer than two values draw nothing", () => {
    const g = trendGeometry([1, 2, null, 3, 4], 120, 44)!;
    expect(g.lines).toHaveLength(2);
    expect(g.areas).toHaveLength(2);
    expect(g.at(2)).toBeNull();
    expect(trendGeometry([5], 120, 44)).toBeNull();
    expect(lastValue([1, 2, null])).toBe(1);
  });
});

describe("paged", () => {
  const list = Array.from({ length: 54 }, (_, i) => i + 1);
  test("slices a page and says which rows it shows", () => {
    const p = paged(list, 3, 25);
    expect(p.rows).toEqual([51, 52, 53, 54]);
    expect([p.page, p.pages, p.from, p.to, p.total]).toEqual([3, 3, 51, 54, 54]);
  });
  test("a page past the end, or below one, is clamped", () => {
    expect(paged(list, 9, 25).page).toBe(3);
    expect(paged(list, 0, 25).page).toBe(1);
  });
  test("an empty list is one empty page", () => {
    const p = paged([], 1, 25);
    expect([p.page, p.pages, p.from, p.to, p.rows.length]).toEqual([1, 1, 0, 0, 0]);
  });
});

describe("pageList", () => {
  test("few pages are all listed", () => {
    expect(pageList(2, 5)).toEqual([1, 2, 3, 4, 5]);
  });
  test("many pages keep the ends and the neighbours, with gaps", () => {
    expect(pageList(10, 20)).toEqual([1, null, 9, 10, 11, null, 20]);
    expect(pageList(1, 20)).toEqual([1, 2, 3, 4, null, 20]);
    expect(pageList(20, 20)).toEqual([1, null, 17, 18, 19, 20]);
  });
});
