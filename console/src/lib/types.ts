// Shapes of the management API's answers (see docs/management.md).

export type Role = "viewer" | "admin";

export interface Backend {
  address: string;
  weight: number;
  healthy: boolean;
  /** False when the pool has no health check: `healthy` then only means not marked down. */
  checked?: boolean;
  ejected: boolean;
  /** Milliseconds until an ejected backend is tried again. */
  ejected_ms: number;
  in_flight: number;
  http_version: string;
  tls: boolean;
  requests: number;
  failures: number;
}

export interface Pool {
  name: string;
  balance: "RoundRobin" | "Random" | "LeastConn" | "Hash" | string;
  hash_key: string | null;
  retries: number;
  health_check: {
    type: "http" | "tcp";
    path: string | null;
    interval_seconds: number;
    timeout_seconds: number;
  } | null;
  passive: { failures: number; eject_seconds: number } | null;
  backends: Backend[];
}

export interface SiteStatus {
  id: string;
  hosts: string[];
  upstream: string | null;
  files: string | null;
  cache: boolean;
  cache_settings: {
    default_ttl_seconds: number | null;
    stale_if_error_seconds: number;
    match: boolean;
  } | null;
  /** What the site has in the shared cache now; null when the site does not cache. */
  cache_usage?: { objects: number; bytes: number } | null;
  plugins: string[];
  mtls: "optional" | "required" | null;
  certificate: string | null;
  force_https: boolean;
  hsts: boolean;
  max_body: number | null;
  connect_timeout_seconds: number;
  read_timeout_seconds: number;
  compression: boolean;
}

export interface Certificate {
  name: string;
  names: string[];
  issuer: string | null;
  not_before: string;
  not_after: string;
  expires_in_days: number;
}

export interface AcmeSite {
  id: string;
  hosts: string[];
  file: string;
  not_after: string | null;
  renew_at: string | null;
  last_error: string | null;
  retry_at: string | null;
}

export interface Status {
  version: string;
  hostname: string;
  pid: number;
  started: string;
  uptime_seconds: number;
  config: { path: string; loaded: string; last_reload: { at: string; ok: boolean; error: string | null } };
  host_names: number;
  sites: SiteStatus[];
  upstreams: Pool[];
  certificates: Certificate[];
  acme: { directory: string; sites: AcmeSite[] } | null;
  crowdsec: {
    lapi_url: string;
    decisions: number;
    last_pull: string | null;
    last_error: string | null;
    failures_in_a_row: number;
    update_interval_seconds: number;
    appsec: boolean;
    appsec_settings: { url: string; timeout_ms: number; fails_open: boolean } | null;
  } | null;
  cache: {
    objects: number;
    bytes: number;
    evicted: number;
    max_size: number | null;
    max_object_size: number | null;
    lock_timeout_seconds: number;
  };
  access_log: string | null;
}

export interface Point {
  at: number;
  requests: number;
  errors_5xx: number;
  p99_ms: number | null;
  /** p99 is above the histogram's last bound (`p99_ms`): only "more than" it is known. */
  p99_over?: boolean;
  in_flight: number;
  /** WebSocket and Server-Sent Events open, not counted in `in_flight`. */
  streams_open?: number;
  blocked: number;
}

export interface Summary {
  step_seconds: number;
  point_seconds: number;
  covered_seconds: number;
  points: Point[];
  current: Point | null;
  blocked: { by: string; count: number }[];
  /** Per site over up to the last hour, busiest first (`-`: no site matched the host). */
  sites?: SiteTraffic[];
}

export interface SiteTraffic {
  site: string;
  requests: number;
  errors_5xx: number;
  /** Requests in the newest minute. */
  per_min: number;
  p99_ms: number | null;
  p99_over: boolean;
  /** Requests per minute, oldest first. */
  trend: number[];
  window_seconds: number;
}

export interface Revision {
  id: number;
  sha256: string;
  source: "startup" | "api" | "cli" | "external" | "rollback" | string;
  actor: string;
  operation_id: number | null;
  created_at: number;
  size: number;
  content_available: boolean;
}

export interface RevisionDetail {
  revision: Revision;
  document: string | null;
  diff_from_previous: string | null;
  secrets_changed: boolean | null;
}

export interface ConfigState {
  revision: number | null;
  latest: Revision | null;
  active: { revision: number | null; sha256: string; loaded_at: number };
  file: { path: string; sha256: string | null; matches_active: boolean };
  in_sync: boolean;
  drift: { sha256: string | null; error: string; at: number } | null;
  last_reload: { ok: boolean; error: string | null };
  ownership: "shared" | "exclusive";
  pending_restart: string[];
  redacted_secrets: number;
  document: string;
}

export interface Validation {
  base_revision: number;
  candidate_sha256: string;
  changed: boolean;
  diff: string;
  secrets_changed: boolean;
  warnings: string[];
  pending_restart: string[];
}

export interface Operation {
  id: number;
  kind: string;
  actor: string;
  base_revision: number;
  candidate_sha256: string;
  state: "prepared" | "persisted" | "applying" | "active" | "failed" | "rolled_back";
  result_revision: number | null;
  error: string | null;
  warnings: string[];
  pending_restart: string[];
  created_at: number;
  updated_at: number;
}

export interface ChangeResult {
  operation: Operation;
  replayed: boolean;
}

export interface User {
  id: number;
  username: string;
  role: Role;
  disabled: boolean;
  created_at: number;
  updated_at: number;
  password_changed_at: number;
  sessions: number;
  last_sign_in: number | null;
  /** `oidc`: an account of the single sign-on provider (its role comes from there). */
  kind: "local" | "oidc";
}

export interface Token {
  id: number;
  name: string;
  role: Role;
  created_by: string;
  created_at: number;
  expires_at: number | null;
  last_used_at: number | null;
  revoked_at: number | null;
}

export interface SessionInfo {
  id: number;
  created_at: number;
  last_seen_at: number;
  expires_at: number;
  client_ip: string;
  user_agent: string;
  current: boolean;
}

export interface AuditRecord {
  id: number;
  at: number;
  actor_kind: string;
  actor_id: number | null;
  actor_name: string;
  action: string;
  target: string;
  outcome: "ok" | "denied" | "failed";
  client_ip: string;
  detail: Record<string, unknown> | null;
}

export interface CrowdSecDecision {
  id: number | null;
  origin: string | null;
  scenario: string | null;
  scope: string | null;
  value: string | null;
  duration: string | null;
  type: string | null;
  until: string | null;
  simulated?: boolean;
}

export interface WhitelistStatus {
  file: string | null;
  configured: boolean;
  writable: boolean;
  reason: string | null;
  ip: string[];
  cidr: string[];
}

export interface ThreatEvent {
  id: number;
  timestamp: string;
  site: string;
  client_ip: string;
  category: string;
  rule: string;
  place: string;
  action: "block" | "log";
  method: string;
  host: string;
  uri: string;
}

export interface ThreatCategoryStat {
  category: string;
  blocked: number;
  logged: number;
  total: number;
}

export interface ThreatStats {
  total_blocked: number;
  total_logged: number;
  categories: ThreatCategoryStat[];
}

export interface ThreatResponse {
  active: boolean;
  stats: ThreatStats;
  events: ThreatEvent[];
}



/** `GET /api/v1/security/limits`: every rate_limit and concurrency in the running configuration. */
export interface LimitRule {
  site: string;
  /** Position in the site's plugin list, from 1. */
  rule: number;
  kind: "rate_limit" | "concurrency";
  requests?: number;
  per_seconds?: number;
  max?: number;
  key: string;
  match: string | null;
  status: number;
  mode: "block" | "log";
  block_for_seconds?: number | null;
  /** Since the rule's settings last changed. */
  refused: number;
  logged: number;
}

/** A key that went over a limit (header keys come as a fingerprint, never the value). */
export interface LimitHit {
  site: string;
  rule: number;
  kind: "rate_limit" | "concurrency";
  who: string;
  client: string | null;
  refused: number;
  logged: number;
  first_seen: number;
  last_seen: number;
  /** Unix seconds a `block_for` penalty ends, while it lasts. */
  blocked_until: number | null;
}

export interface LimitsResponse {
  rules: LimitRule[];
  recent: LimitHit[];
  blocked_now: number;
}

/** `GET /api/v1/security/bots`. */
export interface BotPolicyRow {
  site: string;
  rule: number;
  policy: Record<string, "allow" | "log" | "block">;
  verify_search_engines: boolean;
  status: number;
  match: string | null;
}

export interface BotAgentRow {
  name: string;
  kind: string;
  requests: number;
  blocked: number;
  logged: number;
  /** Clients that named this search engine from an address that is not its. */
  fake: number;
  last_seen: number;
}

export interface BotsResponse {
  policies: BotPolicyRow[];
  agents: BotAgentRow[];
  catalogue: Record<string, string[]>;
}
