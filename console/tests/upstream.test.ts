import { describe, expect, test } from "bun:test";
import { fromInput, getIn, itemPath, namedPoolNames, plan, poolValue, toInput, type Field, type Section } from "../src/lib/form";

const field = (key: string, type: Field["type"], required = false): Field => ({ key, type, required, label: key, help: "", default: null, choices: [], example: "" });
const pool: Section = { id: "upstream", title: "Pool", map: "upstreams", item: "upstreams.{id}", elsewhere: [], fields: [field("backends", "backends", true), field("retries", "int"), field("health_check.path", "text")] };
const inputs = (raw: unknown) => Object.fromEntries(pool.fields.map((f) => [f.key, toInput(f, getIn(poolValue(raw), f.key))]));

describe("upstream configuration targets", () => {
  test("literal dotted pool keys on create and edit", () => {
    expect(itemPath(pool, "api")).toBe("upstreams.api");
    expect(itemPath(pool, "api.v1")).toBe('upstreams["api.v1"]');
    expect(plan(pool, null, { backends: "http://a:1" }, "api.v1").ops).toEqual([{ op: "set", path: 'upstreams["api.v1"]', value: { backends: ["http://a:1"] } }]);
    const old = { backends: ["http://a:1"] };
    expect(plan(pool, old, { ...inputs(old), retries: "2" }, "api.v1").ops).toEqual([{ op: "set", path: 'upstreams["api.v1"].retries', value: 2 }]);
  });
  test("inline edits use the resolved path and preserve fields outside the form", () => {
    const old = { backends: ["h2c://a:1"], health_check: { path: "/ready", host: "internal" }, sni: "api.test", future: { keep: true } };
    const path = "sites[id=app.test].upstream";
    expect(plan(pool, old, { ...inputs(old), backends: "h2c://b:2" }, "site:app.test", path).ops).toEqual([{ op: "set", path: path + ".backends", value: ["h2c://b:2"] }]);
  });
  test("rule targets use the resolved plugin and rule indexes", () => {
    const old = { backends: ["http://a:1"] };
    const path = "sites[id=app].plugins[1].rules[2].action.proxy.upstream";
    expect(plan(pool, old, { ...inputs(old), retries: "3" }, "site:app:rule2.3", path).ops).toEqual([{ op: "set", path: path + ".retries", value: 3 }]);
  });
  test("untouched URL shorthand stays a scalar and produces no patch", () => {
    const url = "https://a:443";
    expect(inputs(url).backends).toBe(url);
    expect(plan(pool, url, inputs(url), "site:app", "sites[id=app].upstream")).toEqual({ ops: [], errors: {} });
  });
  test("editing URL shorthand replaces that value with a complete pool", () => {
    const url = "http://a:1";
    expect(plan(pool, url, { ...inputs(url), retries: "2", "health_check.path": "/ready" }, "site:app", "sites[id=app].upstream").ops).toEqual([{ op: "set", path: "sites[id=app].upstream", value: { backends: [url], retries: 2, health_check: { path: "/ready" } } }]);
  });
  test("site upstream objects parse as objects, malformed JSON is an input error", () => {
    const f = field("upstream", "upstream");
    const value = { backends: ["http://a:1"], health_check: { type: "tcp" } };
    expect(fromInput(f, JSON.stringify(value))).toEqual({ value });
    expect(fromInput(f, '{"backends":')).toHaveProperty("error");
    expect(fromInput(f, "[]")).toHaveProperty("error");
    expect(fromInput(f, "web")).toEqual({ value: "web" });
    expect(fromInput(f, "h2c://a:1")).toEqual({ value: "h2c://a:1" });
  });
  test("only named pools appear as reusable references", () => {
    expect(namedPoolNames(["api", "api.v1", "site:app", "site:app:rule1.1"])).toEqual(["api", "api.v1"]);
  });
});
