// How a form's fields are grouped and when a field shows. The schema says what each field
// is; this says where it sits. A field no group names lands in "Other", so a field the
// backend adds later is never hidden.

import type { Field, Section } from "./form";

export interface Group {
  title: string;
  about?: string;
  keys: string[];
  /** Folded until opened, unless one of its fields is set. */
  folded?: boolean;
}

const LAYOUT: Record<string, Group[]> = {
  site: [
    // What a new site needs, in the order Nginx Proxy Manager asks: names, then where to.
    { title: "General", keys: ["hosts", "id", "enabled"] },
    { title: "Forward to", about: "Where requests go", keys: ["upstream"] },
    { title: "HTTPS", keys: ["force_https", "acme", "acme_challenge", "hsts", "cert", "mtls"] },
    { title: "Plugins", about: "Run in order on every request", keys: ["plugins"] },
    { title: "Headers and upgrades", about: "What reaches the backend", keys: ["upstream_host", "upgrade", "upgrade_idle_timeout", "forwarded_for"], folded: true },
    { title: "Files", about: "Serve requests from a directory", keys: ["files"], folded: true },
    { title: "Cache", keys: ["cache", "cache.default_ttl", "cache.stale_if_error", "cache.match"], folded: true },
    { title: "Limits and timeouts", keys: ["max_body_size", "request_buffering", "request_body_memory", "connect_timeout", "read_timeout", "write_timeout", "compression"], folded: true },
    { title: "Client address", about: "Which address counts as the client", keys: ["real_ip_header", "real_ip"], folded: true },
    { title: "Block page", about: "What a refused client sees", keys: ["block_page.enabled", "block_page.contact", "block_page.language"], folded: true },
  ],
  upstream: [
    { title: "Backends", keys: ["backends", "balance", "hash_key", "retries", "resolve_interval"] },
    {
      title: "Health check",
      about: "Active probes of every backend",
      keys: ["health_check.type", "health_check.path", "health_check.host", "health_check.expect", "health_check.interval", "health_check.timeout", "health_check.rise", "health_check.fall"],
    },
    { title: "Passive ejection", about: "Errors on real traffic take a backend out for a while", keys: ["passive.failures", "passive.eject"], folded: true },
    { title: "Protocol and TLS", keys: ["http_version", "http2_max_streams", "verify_tls", "sni", "ca", "client_cert", "client_key"], folded: true },
  ],
  certificate: [{ title: "Certificate", keys: ["name", "cert", "key"] }],
  // Sections that exist once.
  cache: [{ title: "Shared cache", keys: ["max_size", "max_object_size", "lock_timeout"] }],
  defaults: [
    { title: "Timeouts", keys: ["connect_timeout", "read_timeout", "write_timeout", "upstream_idle_timeout", "keepalive_timeout"] },
    { title: "Requests and responses", keys: ["max_body_size", "request_buffering", "request_body_memory", "request_body_temp_dir", "compression", "server_header", "forwarded_for"] },
    { title: "Block page", about: "What a refused client sees", keys: ["block_page.enabled", "block_page.contact", "block_page.language", "block_page.template"] },
  ],
  listen: [
    { title: "Addresses", keys: ["http", "https"] },
    { title: "HTTP", keys: ["h2c", "http1_pipelining", "h2_websocket"] },
    { title: "PROXY protocol", about: "From a layer-4 load balancer; both lists are needed", keys: ["proxy_protocol.listeners", "proxy_protocol.trusted", "proxy_protocol.timeout"], folded: true },
    { title: "TCP keepalive", about: "Probes on idle connections", keys: ["tcp_keepalive.idle", "tcp_keepalive.interval", "tcp_keepalive.count", "tcp_keepalive.user_timeout"], folded: true },
  ],
  tls: [
    { title: "Certificates", keys: ["default_cert", "watch_interval", "acme_webroot"] },
    { title: "ACME", about: "Automatic certificates for sites with ACME on", keys: ["acme.email", "acme.directory", "acme.storage", "acme.profile", "acme.renew_before", "acme.ca_file"] },
  ],
  crowdsec: [
    { title: "Local API", keys: ["lapi_url", "api_key", "api_key_file", "update_interval", "drop_connections", "ca_file", "ban_page"] },
    { title: "Which decisions", keys: ["origins", "scenarios_containing", "scenarios_not_containing"], folded: true },
    { title: "AppSec", about: "Request inspection (WAF)", keys: ["appsec.url", "appsec.timeout", "appsec.failure_action", "appsec.body_limit"], folded: true },
    { title: "From the console", about: "Ban, unban and the allowlist on the Security page", keys: ["admin_credentials_file", "whitelist_file"], folded: true },
  ],
  server: [
    { title: "Workers", keys: ["threads", "work_stealing", "upstream_keepalive_pool_size", "client_header_timeout", "write_buffer", "transparent_huge_pages"] },
    { title: "Stopping and upgrading", keys: ["shutdown_grace", "shutdown_timeout", "pid_file", "upgrade_sock", "error_log"], folded: true },
  ],
  management: [
    { title: "Sign-in and sessions", keys: ["password_login", "session_lifetime", "session_idle_timeout", "public_url", "allowed_hosts"] },
    { title: "Access and history", keys: ["monitoring", "config_ownership", "audit_retention", "revision_retention"] },
  ],
};

/** The section's fields in groups, in the layout's order, then any left over. */
export function groups(s: Section): { group: Group; fields: Field[] }[] {
  const byKey = new Map(s.fields.map((f) => [f.key, f]));
  const used = new Set<string>();
  const out = (LAYOUT[s.id] ?? []).map((g) => {
    const fields = g.keys.flatMap((k) => {
      const f = byKey.get(k);
      if (!f) return [];
      used.add(k);
      return [f];
    });
    return { group: g, fields };
  });
  const rest = s.fields.filter((f) => !used.has(f.key));
  // A section without a layout is one group named after it.
  if (rest.length) out.push({ group: { title: out.length ? "Other" : s.single ? "Settings" : s.title, keys: rest.map((f) => f.key) }, fields: rest });
  return out.filter((g) => g.fields.length);
}

/** Whether a field applies given the others: settings of something switched off stay out. */
export function shows(key: string, inputs: Record<string, string>): boolean {
  if (key === "hash_key") return inputs["balance"] === "hash";
  if (key.startsWith("health_check.") && key !== "health_check.type") {
    const t = inputs["health_check.type"] ?? "";
    if (t === "off") return false;
    if ((key === "health_check.path" || key === "health_check.host" || key === "health_check.expect") && t === "tcp") return false;
  }
  if (key.startsWith("cache.")) return inputs["cache"] === "true";
  if (key === "block_page.contact" || key === "block_page.language") return inputs["block_page.enabled"] !== "false";
  if (key === "http2_max_streams") return inputs["http_version"] !== "1.1" && inputs["http_version"] !== "";
  return true;
}
