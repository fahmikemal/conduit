// Unit tests of the console's pure logic: `bun test` in console/.
import { describe, expect, test } from "bun:test";
import { parse, yamlPath } from "../src/lib/diff";
import { changedLines, markerLines, matches, merge3 } from "../src/lib/linediff";
import { fromInput, plan, toInput, type Field, type Section } from "../src/lib/form";
import { bytesParts, setting, span, when } from "../src/lib/format";
import { attention, backendState, balanceLabel, certLabel, healthCount, poolSummary, protocolLabel } from "../src/lib/health";
import type { Backend, ConfigState, Pool, Status } from "../src/lib/types";
import { sparkSegments } from "../src/lib/spark";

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
      { op: "remove", path: "sites[id=app].hsts" },
      { op: "set", path: "sites[id=app].max_body_size", value: "10m" },
      { op: "set", path: "sites[id=app].cache.default_ttl", value: "1h" },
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

describe("sparkSegments", () => {
  const ys = (seg: string) => seg.split(" ").map((p) => Number(p.split(",")[1]));
  test("a steady series is a level line through the middle, whatever its size", () => {
    for (const v of [2655, 2, 0, 0.004]) {
      const [seg] = sparkSegments([v, v, v, v], 120, 32);
      expect(new Set(ys(seg))).toEqual(new Set([16]));
    }
  });
  test("noise in a busy series stays a ripple", () => {
    const [seg] = sparkSegments([2650, 2660, 2655, 2652], 120, 32);
    const y = ys(seg);
    expect(Math.max(...y) - Math.min(...y)).toBeLessThan(2);
  });
  test("a real change uses the box, inside its padding", () => {
    const [seg] = sparkSegments([0, 0, 1, 0], 120, 32);
    expect(Math.min(...ys(seg))).toBe(3);
    expect(Math.max(...ys(seg))).toBe(29);
  });
  test("gaps split the line, and fewer than two values draw nothing", () => {
    expect(sparkSegments([1, 2, null, 3, 4], 120, 32)).toHaveLength(2);
    expect(sparkSegments([5], 120, 32)).toEqual([]);
  });
});
