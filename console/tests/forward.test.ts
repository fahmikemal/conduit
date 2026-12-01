import { describe, expect, test } from "bun:test";
import { backendsText, forwardProblem, joinBackend, siteIdFrom, splitBackend, tidyHost } from "../src/lib/forward";

describe("backend URL as scheme, host and port", () => {
  test("round trips what conduit accepts", () => {
    for (const line of ["http://10.0.0.12:8080", "https://app.internal", "h2c://grpc:50051", "http://[::1]:3000", "http://a:1 weight=3", "http://a:1/base"]) {
      expect(backendsText([splitBackend(line)])).toBe(line);
    }
  });
  test("parts of a URL", () => {
    expect(splitBackend("https://app.internal:8443 weight=2")).toEqual({ scheme: "https", host: "app.internal", port: "8443", rest: "", weight: "2" });
    expect(splitBackend("http://[fd00::5]:80")).toMatchObject({ host: "fd00::5", port: "80" });
  });
  test("an IPv6 host is bracketed, an empty host is no backend", () => {
    expect(joinBackend({ scheme: "http", host: "fd00::5", port: "80", rest: "", weight: "1" })).toBe("http://[fd00::5]:80");
    expect(backendsText([{ scheme: "http", host: " ", port: "80", rest: "", weight: "1" }])).toBe("");
  });
  test("problems a person can fix", () => {
    const row = (host: string, port = "") => ({ scheme: "http" as const, host, port, rest: "", weight: "1" });
    expect(forwardProblem(row(""))).toBe("");
    expect(forwardProblem(row("", "80"))).toContain("host");
    expect(forwardProblem(row("a/b"))).toContain("without http:// or a path");
    // Still in the box, a URL or host:port already counts as its parts.
    expect(forwardProblem(row("http://a"))).toBe("");
    expect(forwardProblem(row("a", "70000"))).toContain("1 to 65535");
    expect(forwardProblem(row("a", "8080"))).toBe("");
    expect(forwardProblem(row("a:8080"))).toBe("");
    expect(forwardProblem(row("a:b"))).toContain("own box");
    expect(forwardProblem(row("fd00::5", "80"))).toBe("");
  });
  test("a URL or host:port left in the host box is taken apart", () => {
    const row = { scheme: "http" as const, host: "", port: "", rest: "", weight: "2" };
    expect(tidyHost(row, "https://10.0.0.13:8443")).toEqual({ scheme: "https", host: "10.0.0.13", port: "8443", rest: "", weight: "2" });
    expect(tidyHost(row, "app.internal:3000")).toMatchObject({ scheme: "http", host: "app.internal", port: "3000" });
    expect(tidyHost(row, "[fd00::5]:80")).toMatchObject({ host: "fd00::5", port: "80" });
    expect(tidyHost(row, "fd00::5")).toMatchObject({ host: "fd00::5", port: "" });
    expect(joinBackend({ ...row, host: "10.0.0.13", port: "8443" })).toBe("http://10.0.0.13:8443");
    expect(joinBackend({ ...row, host: "https://10.0.0.13:8443" })).toBe("https://10.0.0.13:8443");
    expect(joinBackend({ ...row, host: "10.0.0.13:81", port: "80" })).toBe("http://10.0.0.13:81");
  });
});

describe("a site id from its host names", () => {
  test("the first name, without a wildcard, unique", () => {
    expect(siteIdFrom("shop.example.com\nwww.shop.example.com", [])).toBe("shop.example.com");
    expect(siteIdFrom("*.shop.example.com", [])).toBe("shop.example.com");
    expect(siteIdFrom("App.Example.com", ["app.example.com", "app.example.com-2"])).toBe("app.example.com-3");
    expect(siteIdFrom("", [])).toBe("");
  });
});
