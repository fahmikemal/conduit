// A backend URL as the parts a person types: scheme, host and port (as Nginx Proxy Manager
// asks for them), and back. Whatever the parts do not cover (a path) rides along unchanged.

export type Scheme = "http" | "https" | "h2c";
export interface Forward {
  scheme: Scheme;
  host: string;
  port: string;
  /** Anything after the port, kept as written. */
  rest: string;
  weight: string;
}

const URL_RE = /^(https?|h2c):\/\/(\[[^\]]*\]|[^:/?#\s]*)(?::(\d*))?(.*)$/;

/** One backend line ("http://a:1" or "http://a:1 weight=2") as its parts. */
export function splitBackend(line: string): Forward {
  const m = /^(\S+)(?:\s+weight=(\d+))?$/.exec(line.trim());
  const url = m?.[1] ?? line.trim();
  const weight = m?.[2] ?? "1";
  const u = URL_RE.exec(url);
  if (!u) return { scheme: "http", host: url, port: "", rest: "", weight };
  const host = (u[2] ?? "").replace(/^\[(.*)\]$/, "$1");
  return { scheme: u[1] as Scheme, host, port: u[3] ?? "", rest: u[4] ?? "", weight };
}

/** The URL of the parts; "" while no host is typed. A URL or host:port still in the host box
 * counts as what it says, whether or not the box was left. */
export function joinBackend(row: Forward): string {
  const f = tidyHost(row, row.host);
  const host = f.host.trim();
  if (!host) return "";
  // Only an IPv6 address has two colons or more; it is written in brackets.
  const h = (host.match(/:/g)?.length ?? 0) >= 2 && !host.startsWith("[") ? `[${host}]` : host;
  const port = f.port.trim();
  return `${f.scheme}://${h}${port ? `:${port}` : ""}${f.rest}`;
}

/** The backends field's text for these rows (rows without a host left out). */
export function backendsText(rows: Forward[]): string {
  return rows
    .map((r) => {
      const url = joinBackend(r);
      if (!url) return "";
      const w = r.weight.trim();
      return w && w !== "1" ? `${url} weight=${w}` : url;
    })
    .filter(Boolean)
    .join("\n");
}

/**
 * What was typed or pasted into the host box, taken apart: a whole URL, or `host:port`.
 * Anything else is the host as it is.
 */
export function tidyHost(row: Forward, text: string): Forward {
  const t = text.trim();
  if (/^(https?|h2c):\/\/\S/.test(t)) return { ...splitBackend(t), weight: row.weight };
  const m = /^([^:\s/[\]]+):(\d{1,5})$/.exec(t) ?? /^\[([^\]]+)\]:(\d{1,5})$/.exec(t);
  if (m) return { ...row, host: m[1] ?? "", port: m[2] ?? "" };
  return { ...row, host: text };
}

/** What is wrong with a row as typed, or "". */
export function forwardProblem(row: Forward): string {
  const f = tidyHost(row, row.host);
  const host = f.host.trim();
  if (!host && !f.port.trim()) return "";
  if (!host) return "Enter the host name or IP address";
  if (/\s|\//.test(host)) return "Only the host name or IP address, without http:// or a path";
  if ((host.match(/:/g)?.length ?? 0) === 1) return "Put the port in its own box";
  const port = f.port.trim();
  if (port && (!/^\d+$/.test(port) || Number(port) < 1 || Number(port) > 65535)) return "The port is a number from 1 to 65535";
  return "";
}

/**
 * A site id from its first host name: the name itself (ids may hold dots), without a
 * leading `*.`, unique among `taken`.
 */
export function siteIdFrom(hosts: string, taken: string[]): string {
  const first = hosts.split(/[\n,]/).map((h) => h.trim()).find(Boolean) ?? "";
  const base = first.replace(/^\*\./, "").toLowerCase().replace(/[^a-z0-9._-]+/g, "-").replace(/^[-.]+|[-.]+$/g, "");
  if (!base) return "";
  if (!taken.includes(base)) return base;
  for (let n = 2; ; n++) if (!taken.includes(`${base}-${n}`)) return `${base}-${n}`;
}
