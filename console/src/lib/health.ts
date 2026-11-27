// States derived from /status and /config: a backend's health, a pool's summary and the
// list of things that need attention.

import { span } from "./format";
import type { Backend, ConfigState, Pool, Status } from "./types";

export type Tone = "ok" | "warn" | "bad" | "off";

export function backendState(b: Backend): { tone: Tone; word: string } {
  if (!b.healthy) return { tone: "bad", word: "Down" };
  if (b.ejected) return { tone: "warn", word: "Ejected" };
  // No health check: nothing has looked, so it is not shown as healthy.
  if (b.checked === false) return { tone: "off", word: "Not checked" };
  return { tone: "ok", word: "Healthy" };
}

export interface PoolSummary {
  total: number;
  ok: number;
  warn: number;
  bad: number;
  /** Backends of pools without a health check. */
  off: number;
}

export function poolSummary(pools: Pool[]): PoolSummary {
  const s = { total: 0, ok: 0, warn: 0, bad: 0, off: 0 };
  for (const p of pools)
    for (const b of p.backends) {
      s.total++;
      s[backendState(b).tone]++;
    }
  return s;
}

/** One pool's state in a word, worst first: down, ejected, not checked, healthy. */
export function poolHealth(p: Pool): { tone: Tone; word: string } {
  const t = poolSummary([p]);
  if (!t.total) return { tone: "off", word: "No backends" };
  if (t.bad) return { tone: "bad", word: t.bad === t.total ? "Down" : `${t.bad} of ${t.total} down` };
  if (t.warn) return { tone: "warn", word: t.warn === t.total ? "Ejected" : `${t.warn} of ${t.total} ejected` };
  if (t.off) return { tone: "off", word: "Not checked" };
  return { tone: "ok", word: "Healthy" };
}

/** "3 / 4 healthy", leaving out backends nothing checks; "5 not checked" when none is. */
export function healthCount(h: PoolSummary): string {
  const checked = h.total - h.off;
  if (!checked) return `${h.off} not checked`;
  return `${h.ok} / ${checked} healthy${h.off ? ` · ${h.off} not checked` : ""}`;
}

export function balanceLabel(p: Pool): string {
  switch (p.balance) {
    case "RoundRobin":
      return "round robin";
    case "Random":
      return "random";
    case "LeastConn":
      return "least connections";
    case "Hash": {
      const k = p.hash_key ?? "client_ip";
      const what = k === "client_ip" ? "client IP" : k.replace(":", " ");
      return `hash · ${what}`;
    }
    default:
      return p.balance.toLowerCase();
  }
}

export function checkLabel(p: Pool): string | null {
  const c = p.health_check;
  if (!c) return null;
  const every = span(c.interval_seconds);
  return c.type === "tcp" ? `TCP · ${every}` : `GET ${c.path ?? "/"} · ${every}`;
}

export function protocolLabel(b: Backend): string {
  const v = b.http_version;
  if (v === "auto") return b.tls ? "auto → HTTP/2" : "HTTP/1.1";
  if (v === "2" || v === "h2" || v === "HTTP/2") return "HTTP/2";
  if (v === "1" || v === "1.1" || v === "HTTP/1.1") return "HTTP/1.1";
  return v;
}

/** One row of "Needs attention". `key` identifies it across refreshes. */
export interface Attention {
  key: string;
  tone: "bad" | "warn";
  object: string;
  reason: string;
  to: string;
}

export const EXPIRING_DAYS = 14;

/** ACME certificates are stored as `acme:<site>`; the console names them by the site. */
export function certLabel(name: string): string {
  return name.startsWith("acme:") ? name.slice(5) : name;
}

export function attention(s: Status | null, c: ConfigState | null): Attention[] {
  const out: Attention[] = [];
  if (s) {
    if (!s.config.last_reload.ok)
      out.push({
        key: "reload",
        tone: "bad",
        object: "Reload failed",
        reason: s.config.last_reload.error ?? "the running configuration was kept",
        to: "configuration",
      });
    for (const p of s.upstreams)
      for (const b of p.backends) {
        const st = backendState(b);
        if (st.tone === "bad")
          out.push({ key: `down:${p.name}:${b.address}`, tone: "bad", object: b.address, reason: `Backend down · pool ${p.name}`, to: `upstreams#${p.name}` });
        else if (st.tone === "warn")
          out.push({
            key: `ejected:${p.name}:${b.address}`,
            tone: "warn",
            object: b.address,
            reason: `Ejected · pool ${p.name}${b.ejected_ms ? ` · back in ${span(b.ejected_ms / 1000)}` : ""}`,
            to: `upstreams#${p.name}`,
          });
      }
    const acme = new Map((s.acme?.sites ?? []).map((a) => [a.id, a]));
    for (const a of acme.values())
      if (a.last_error)
        out.push({ key: `acme:${a.id}`, tone: "bad", object: a.id, reason: "Certificate renewal failing", to: `certificates?c=${encodeURIComponent(a.id)}` });
    for (const cert of s.certificates) {
      if (cert.name.startsWith("acme:") && acme.get(cert.name.slice(5))?.last_error) continue;
      if (cert.expires_in_days < 0)
        out.push({ key: `cert:${cert.name}`, tone: "bad", object: certLabel(cert.name), reason: "Certificate expired", to: `certificates?c=${encodeURIComponent(certLabel(cert.name))}` });
      else if (cert.expires_in_days <= EXPIRING_DAYS)
        out.push({
          key: `cert:${cert.name}`,
          tone: "warn",
          object: certLabel(cert.name),
          reason: `Certificate · ${cert.expires_in_days} ${cert.expires_in_days === 1 ? "day" : "days"} left`,
          to: `certificates?c=${encodeURIComponent(certLabel(cert.name))}`,
        });
    }
    if (s.crowdsec && (s.crowdsec.failures_in_a_row > 0 || s.crowdsec.last_error))
      out.push({
        key: "crowdsec",
        tone: "bad",
        object: "CrowdSec",
        reason: `Decision pulls failing${s.crowdsec.failures_in_a_row ? ` × ${s.crowdsec.failures_in_a_row}` : ""}`,
        to: "security",
      });
  }
  if (c) {
    if (c.drift)
      out.push({ key: "drift", tone: "warn", object: "Configuration file", reason: `Changed outside management · ${c.drift.error}`, to: "configuration" });
    else if (!c.in_sync)
      out.push({ key: "sync", tone: "warn", object: "Configuration file", reason: "Differs from the running configuration", to: "configuration" });
    for (const k of c.pending_restart)
      out.push({ key: `restart:${k}`, tone: "warn", object: k, reason: `Restart pending${c.revision != null ? ` · revision ${c.revision}` : ""}`, to: "configuration" });
  }
  // Failures first, then warnings; stable within each.
  return out.sort((a, b) => (a.tone === b.tone ? 0 : a.tone === "bad" ? -1 : 1));
}

/** When the console first saw each attention item, so rows can say since when. */
const firstSeen = new Map<string, number>();

export function seenSince(items: Attention[], now = Date.now()): Map<string, number> {
  const live = new Set(items.map((i) => i.key));
  for (const k of firstSeen.keys()) if (!live.has(k)) firstSeen.delete(k);
  for (const i of items) if (!firstSeen.has(i.key)) firstSeen.set(i.key, now);
  return firstSeen;
}
