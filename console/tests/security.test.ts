import { describe, expect, test } from "bun:test";
import { botPolicy, describePlugin, shortDuration, withPlugin } from "../src/lib/struct";
import { hitState, keyWord, kindsWith, kindWord, limitDetail, limitWord, perWord } from "../src/lib/limits";
import type { LimitHit, LimitRule } from "../src/lib/types";

describe("bots settings", () => {
  test("a bare bots entry means the defaults", () => {
    expect(botPolicy(null)).toEqual({ ai_training: "block", ai_assistants: "allow", search_engines: "allow", seo: "allow", scripts: "allow", no_user_agent: "allow" });
  });
  test("given actions win, unknown ones fall back to the default", () => {
    const p = botPolicy({ seo: "block", scripts: "log", ai_training: "deny" });
    expect([p.seo, p.scripts, p.ai_training]).toEqual(["block", "log", "block"]);
  });
  test("the card summary counts kinds per action", () => {
    expect(describePlugin("bots", null)).toBe("block 1 · verify search engines");
    expect(describePlugin("bots", { ai_training: "allow", verify_search_engines: false })).toBe("allow all");
    expect(describePlugin("bots", { seo: "log", match: { path: { prefix: "/api" } } })).toBe("block 1 · log 1 · verify search engines · when path starts /api");
  });
});

describe("limit summaries", () => {
  test("rate_limit and concurrency cards name the mode and the penalty", () => {
    expect(describePlugin("rate_limit", { requests: 5, per: "1m", block_for: "15m" })).toBe("5 per 1m by client_ip · block for 15m");
    expect(describePlugin("rate_limit", { requests: 5, mode: "log" })).toBe("5 per 1s by client_ip · log only");
    expect(describePlugin("concurrency", { max: 4, mode: "log" })).toBe("4 at once by client_ip · log only");
  });
  test("durations read short", () => {
    expect([shortDuration(0), shortDuration(45), shortDuration(90), shortDuration(3600), shortDuration(90061)]).toEqual(["0s", "45s", "1m 30s", "1h", "1d 1h"]);
  });
  test("windows read as a unit when they are one", () => {
    expect([perWord(1), perWord(60), perWord(3600), perWord(10), perWord(0.5), perWord(undefined)]).toEqual(["second", "minute", "hour", "10s", "500ms", "second"]);
  });
  const rule = (o: Partial<LimitRule>): LimitRule => ({ site: "s", rule: 1, kind: "rate_limit", key: "client_ip", match: null, status: 429, mode: "block", refused: 0, logged: 0, ...o });
  test("a limit and its details", () => {
    expect(limitWord(rule({ requests: 5, per_seconds: 60 }))).toBe("5 per minute");
    expect(limitWord(rule({ kind: "concurrency", max: 8 }))).toBe("8 at once");
    expect(limitDetail(rule({ key: "header:X-Api-Key", match: "POST · path = /login", block_for_seconds: 900, status: 444 }))).toBe(
      "by header X-Api-Key · only POST · path = /login · then refused for 15m · answers 444",
    );
    expect([keyWord("client_ip"), keyWord("host")]).toEqual(["client", "host"]);
  });
  const hit = (o: Partial<LimitHit>): LimitHit => ({ site: "s", rule: 1, kind: "rate_limit", who: "192.0.2.1", client: "192.0.2.1", refused: 0, logged: 0, first_seen: 0, last_seen: 0, blocked_until: null, ...o });
  test("a client's state: penalty left, refused, or only logged", () => {
    expect(hitState(hit({ refused: 3, blocked_until: 1_000 + 125 }), 1_000)).toEqual({ tone: "bad", word: "Refused · 2m 5s left" });
    expect(hitState(hit({ refused: 3, blocked_until: 900 }), 1_000)).toEqual({ tone: "warn", word: "Refused" });
    expect(hitState(hit({ logged: 2 }), 1_000)).toEqual({ tone: "mute", word: "Logged" });
  });
});

describe("adding a plugin from a link", () => {
  test("appends the plugin with its starting settings", () => {
    expect(withPlugin(undefined, "rate_limit")).toEqual([{ rate_limit: { requests: 10, per: "1s" } }]);
    expect(withPlugin([{ crowdsec: null }], "bots")).toEqual([{ crowdsec: null }, { bots: null }]);
  });
  test("ignores names that are not plugins", () => {
    expect(withPlugin([], "evil")).toBeNull();
    expect(withPlugin([], "__proto__")).toBeNull();
  });
});

describe("bot kinds", () => {
  test("short names and the kinds a policy gives an action", () => {
    expect(kindWord("ai_training")).toBe("AI training");
    expect(kindWord("other")).toBe("other");
    expect(kindsWith({ ai_training: "block", seo: "block", scripts: "log" }, "block")).toEqual(["ai_training", "seo"]);
  });
});
