//! What the console's forms may edit: sites (with their plugins, files, mTLS, cache and
//! client-address settings), upstream pools, TLS certificates and the sections that exist
//! once (cache, defaults, listeners, TLS and ACME, CrowdSec, ...), field by field, with types,
//! choices, defaults and help. The admin listener and management database stay in the file.
//! Structured fields (`plugins`, `files`, `mtls`, `real_ip`, `cache.match`) carry their whole
//! value; the console edits them with their own controls.
//!
//! The form fields are paths below an item (`hosts`, `health_check.interval`); the console
//! sends edits through [super::patch]. A test checks every field against the configuration
//! reader, so this list cannot name a key conduit would refuse.

use serde_json::{Value, json};

struct Field {
    key: &'static str,
    label: &'static str,
    kind: &'static str,
    help: &'static str,
    default: Option<&'static str>,
    choices: &'static [&'static str],
    required: bool,
    /// An example the configuration reader accepts (the schema test writes it).
    example: &'static str,
}

const fn f(
    key: &'static str,
    label: &'static str,
    kind: &'static str,
    help: &'static str,
    example: &'static str,
) -> Field {
    Field {
        key,
        label,
        kind,
        help,
        default: None,
        choices: &[],
        required: false,
        example,
    }
}

const fn d(mut x: Field, default: &'static str) -> Field {
    x.default = Some(default);
    x
}

const fn c(mut x: Field, choices: &'static [&'static str]) -> Field {
    x.choices = choices;
    x
}

const fn r(mut x: Field) -> Field {
    x.required = true;
    x
}

const SITE: &[Field] = &[
    r(f(
        "id",
        "Id",
        "text",
        "Stable name, used in logs, metrics and the console",
        "shop",
    )),
    r(f(
        "hosts",
        "Hosts",
        "list",
        "Exact names, or *.example.com for any subdomain",
        "[shop.example.com]",
    )),
    f(
        "upstream",
        "Upstream",
        "upstream",
        "A pool from upstreams, backends of the site's own, or none for a site that only serves files",
        "http://127.0.0.1:3000",
    ),
    d(
        f(
            "enabled",
            "Enabled",
            "bool",
            "A disabled site answers nothing",
            "true",
        ),
        "true",
    ),
    d(
        f(
            "force_https",
            "Force HTTPS",
            "bool",
            "Redirect plain HTTP to HTTPS",
            "true",
        ),
        "false",
    ),
    f(
        "hsts",
        "HSTS",
        "text",
        "Strict-Transport-Security sent over HTTPS, e.g. max-age=63072000",
        "max-age=63072000",
    ),
    f(
        "cert",
        "Certificate",
        "cert",
        "A certificate name from tls.certs when SNI would pick another",
        "wild",
    ),
    d(
        f(
            "acme",
            "ACME",
            "bool",
            "Obtain and renew a certificate for these hosts (needs tls.acme)",
            "false",
        ),
        "false",
    ),
    c(
        f(
            "acme_challenge",
            "ACME validation",
            "enum",
            "http: the CA fetches a file over port 80; dns: a TXT record through tls.acme.dns, for wildcards and hosts the CA cannot reach. Defaults to dns when a host is a wildcard",
            "dns",
        ),
        &["http", "dns"],
    ),
    f(
        "max_body_size",
        "Body limit",
        "size",
        "Largest request body, e.g. 10m; unlimited when empty",
        "10m",
    ),
    f(
        "request_buffering",
        "Request buffering",
        "size",
        "Read a request body up to this size before connecting to the upstream; larger ones stream. 0: off. Default: defaults.request_buffering",
        "1m",
    ),
    f(
        "request_body_memory",
        "Buffer in memory",
        "size",
        "A buffered body larger than this goes to a temporary file. 0: always memory. Default: defaults.request_body_memory",
        "1m",
    ),
    f(
        "connect_timeout",
        "Connect timeout",
        "duration",
        "Defaults to defaults.connect_timeout",
        "5s",
    ),
    f(
        "read_timeout",
        "Read timeout",
        "duration",
        "Defaults to defaults.read_timeout",
        "60s",
    ),
    f(
        "write_timeout",
        "Write timeout",
        "duration",
        "Defaults to defaults.write_timeout",
        "60s",
    ),
    c(
        d(
            f(
                "upgrade",
                "Upgrades",
                "enum",
                "Protocol upgrades passed upstream: WebSocket only, any, or none",
                "any",
            ),
            "websocket",
        ),
        &["websocket", "any", "off"],
    ),
    f(
        "compression",
        "Compression",
        "bool",
        "Compress responses; defaults to the compression section",
        "true",
    ),
    c(
        f(
            "forwarded_for",
            "X-Forwarded-For",
            "enum",
            "append: the client's entries, then its address; replace: its address only. Defaults to defaults.forwarded_for",
            "replace",
        ),
        &["append", "replace"],
    ),
    f(
        "block_page.enabled",
        "Block page",
        "bool",
        "Explain a refusal (403 from a security plugin, 429 or 503 from a limit) with the URL, time and request id; off: the plain status page. Defaults to defaults.block_page",
        "false",
    ),
    f(
        "block_page.contact",
        "Block page contact",
        "text",
        "Shown on the block page with the request id: an email address, an https:// URL or text",
        "security@example.com",
    ),
    c(
        f(
            "block_page.language",
            "Block page language",
            "enum",
            "auto: from the browser's Accept-Language, English when it names neither",
            "id",
        ),
        &["auto", "en", "id"],
    ),
    f(
        "upstream_host",
        "Upstream Host",
        "text",
        "Host header sent upstream; the client's by default",
        "shop.internal",
    ),
    f(
        "real_ip_header",
        "Real IP header",
        "text",
        "Overrides real_ip.header for this site, e.g. CF-Connecting-IP",
        "CF-Connecting-IP",
    ),
    f(
        "upgrade_idle_timeout",
        "Upgrade idle timeout",
        "duration",
        "An upgraded connection (WebSocket) closes after this long with no data; default: the read timeout",
        "1h",
    ),
    f(
        "mtls",
        "Client certificates",
        "mtls",
        "Mutual TLS: the CA that signs client certificates, and whether clients without one pass",
        "{ ca: /etc/conduit/clients-ca.pem }",
    ),
    f(
        "real_ip",
        "Client address",
        "real_ip",
        "This site's own real_ip: off (the connection's address is the client), or its own header and trusted proxies",
        "false",
    ),
    f(
        "plugins",
        "Plugins",
        "plugins",
        "Run in order on every request of this site",
        "[{ headers: { response: { set: { X-Test: \"1\" } } } }, { ip_filter: { deny: [10.0.0.0/8] } }]",
    ),
    f(
        "files",
        "Files",
        "files",
        "Serve GET and HEAD requests from a directory",
        "{ root: /srv/www, try_files: [\"{path}\", /index.html] }",
    ),
    f(
        "cache",
        "Cache",
        "switch",
        "Keep upstream responses in the shared cache",
        "true",
    ),
    f(
        "cache.match",
        "Cache: only",
        "match",
        "Only these requests use the cache; every GET and HEAD by default",
        "{ path: { prefix: /static } }",
    ),
    f(
        "cache.default_ttl",
        "Cache: default TTL",
        "duration",
        "Caches responses that state no freshness this long; caching on when set",
        "10m",
    ),
    f(
        "cache.stale_if_error",
        "Cache: stale if error",
        "duration",
        "How long a stale response stands in when the upstream fails",
        "1h",
    ),
];

const POOL: &[Field] = &[
    r(f(
        "backends",
        "Backends",
        "backends",
        "http://, https:// or h2c:// URLs, with an optional weight",
        "[http://127.0.0.1:3000]",
    )),
    c(
        d(
            f(
                "balance",
                "Balance",
                "enum",
                "How requests spread over backends",
                "least_conn",
            ),
            "round_robin",
        ),
        &["round_robin", "random", "least_conn", "hash"],
    ),
    f(
        "hash_key",
        "Hash key",
        "text",
        "With balance hash: client_ip, uri, path, header:<name> or cookie:<name>",
        "cookie:session",
    ),
    d(
        f(
            "retries",
            "Retries",
            "int",
            "Further backends tried when connecting fails",
            "2",
        ),
        "1",
    ),
    f(
        "resolve_interval",
        "Resolve interval",
        "duration",
        "Resolve the backends' host names again this often (containers whose address changes); unset: when the configuration loads",
        "5s",
    ),
    d(
        f(
            "verify_tls",
            "Verify TLS",
            "bool",
            "Check certificates of https:// backends",
            "true",
        ),
        "true",
    ),
    f(
        "sni",
        "SNI",
        "text",
        "Name sent and checked for https:// backends; the URL's host by default",
        "api.internal",
    ),
    f(
        "ca",
        "CA file",
        "text",
        "PEM CA certificates for https:// backends from a private PKI; the system store by default",
        "/etc/conduit/backends-ca.pem",
    ),
    f(
        "client_cert",
        "Client certificate",
        "text",
        "PEM chain conduit presents to https:// backends that require mutual TLS",
        "/etc/conduit/edge-client.pem",
    ),
    f(
        "client_key",
        "Client key",
        "text",
        "Private key of the client certificate",
        "/etc/conduit/edge-client.key",
    ),
    c(
        d(
            f(
                "http_version",
                "HTTP version",
                "enum",
                "1.1, 2 (required) or auto (negotiated over TLS)",
                "auto",
            ),
            "1.1",
        ),
        &["1.1", "2", "auto"],
    ),
    c(
        d(
            f(
                "health_check.type",
                "Health check",
                "enum",
                "Active probes of every backend",
                "tcp",
            ),
            "http",
        ),
        &["http", "tcp"],
    ),
    d(
        f(
            "health_check.path",
            "Check path",
            "text",
            "Path of HTTP probes",
            "/healthz",
        ),
        "/",
    ),
    f(
        "health_check.host",
        "Check Host",
        "text",
        "Host header of HTTP probes; the backend's address by default",
        "internal.example",
    ),
    f(
        "health_check.expect",
        "Healthy statuses",
        "codes",
        "Statuses an HTTP probe counts as healthy; any 2xx or 3xx by default",
        "[200, 204]",
    ),
    d(
        f(
            "health_check.interval",
            "Check interval",
            "duration",
            "",
            "10s",
        ),
        "5s",
    ),
    d(
        f(
            "health_check.timeout",
            "Check timeout",
            "duration",
            "",
            "3s",
        ),
        "2s",
    ),
    d(
        f(
            "health_check.rise",
            "Rise",
            "int",
            "Successes that bring a backend back",
            "2",
        ),
        "2",
    ),
    d(
        f(
            "health_check.fall",
            "Fall",
            "int",
            "Failures that take a backend out",
            "3",
        ),
        "3",
    ),
    d(
        f(
            "http2_max_streams",
            "HTTP/2 streams",
            "int",
            "Requests one HTTP/2 connection to a backend carries at once",
            "100",
        ),
        "128",
    ),
    d(
        f(
            "passive.failures",
            "Passive failures",
            "int",
            "Consecutive errors on real traffic before ejection; 0 is off",
            "5",
        ),
        "3",
    ),
    d(
        f(
            "passive.eject",
            "Ejection",
            "duration",
            "How long an ejected backend is skipped",
            "1m",
        ),
        "30s",
    ),
];

const CERT: &[Field] = &[
    r(f(
        "name",
        "Name",
        "text",
        "Referenced by sites' cert",
        "wild",
    )),
    r(f(
        "cert",
        "Certificate file",
        "path",
        "PEM chain, leaf first",
        "/etc/conduit/wild.crt",
    )),
    r(f(
        "key",
        "Key file",
        "path",
        "PEM private key (a path: the key itself never passes through here)",
        "/etc/conduit/wild.key",
    )),
];

/// A section of the configuration that exists once (`cache`, `defaults`, `tls`): its fields
/// are paths below `path`. One the configuration does not have yet is written when a field
/// is set; one whose fields are all cleared is removed.
struct Single {
    id: &'static str,
    title: &'static str,
    path: &'static str,
    about: &'static str,
    fields: &'static [Field],
}

const LANGUAGES: &[&str] = &["auto", "en", "id"];

const SINGLES: &[Single] = &[
    Single {
        id: "cache",
        title: "Cache settings",
        path: "cache",
        about: "The response cache that sites with cache on share",
        fields: &[
            d(
                f(
                    "max_size",
                    "Cache size",
                    "size",
                    "Bodies and headers kept, all sites together; least recently used go first",
                    "128m",
                ),
                "64m",
            ),
            d(
                f(
                    "max_object_size",
                    "Largest object",
                    "size",
                    "Larger responses pass through without being stored",
                    "16m",
                ),
                "8m",
            ),
            d(
                f(
                    "lock_timeout",
                    "Lock timeout",
                    "duration",
                    "How long requests for something being fetched wait for that fetch instead of all going upstream (needs a restart)",
                    "3s",
                ),
                "5s",
            ),
        ],
    },
    Single {
        id: "defaults",
        title: "Defaults",
        path: "defaults",
        about: "What every site gets unless it sets its own",
        fields: &[
            d(
                f(
                    "connect_timeout",
                    "Connect timeout",
                    "duration",
                    "Connecting to a backend",
                    "5s",
                ),
                "10s",
            ),
            d(
                f(
                    "read_timeout",
                    "Read timeout",
                    "duration",
                    "Waiting for a backend's response",
                    "60s",
                ),
                "90s",
            ),
            d(
                f(
                    "write_timeout",
                    "Write timeout",
                    "duration",
                    "Sending a request body to a backend",
                    "60s",
                ),
                "90s",
            ),
            d(
                f(
                    "upstream_idle_timeout",
                    "Upstream idle timeout",
                    "duration",
                    "How long an idle backend connection waits in the pool for reuse",
                    "30s",
                ),
                "60s",
            ),
            d(
                f(
                    "keepalive_timeout",
                    "Client keepalive",
                    "duration",
                    "How long an idle HTTP/1.1 client connection waits for its next request",
                    "60s",
                ),
                "75s",
            ),
            d(
                f(
                    "max_body_size",
                    "Body limit",
                    "size",
                    "Largest request body",
                    "100m",
                ),
                "2000m",
            ),
            d(
                f(
                    "request_buffering",
                    "Request buffering",
                    "size",
                    "Read a request body up to this size before connecting to the upstream; larger ones stream. 0: off",
                    "1m",
                ),
                "0",
            ),
            d(
                f(
                    "request_body_memory",
                    "Buffer in memory",
                    "size",
                    "A buffered body larger than this goes to a temporary file. 0: always memory",
                    "1m",
                ),
                "1m",
            ),
            f(
                "request_body_temp_dir",
                "Buffer directory",
                "path",
                "Where buffered bodies past the memory size go, as files without a name. Default: $TMPDIR or /tmp",
                "/var/lib/conduit/body",
            ),
            d(
                f(
                    "compression",
                    "Compression",
                    "bool",
                    "gzip text-like responses the backend left uncompressed",
                    "false",
                ),
                "true",
            ),
            d(
                f(
                    "server_header",
                    "Server header",
                    "text",
                    "Sent exactly as written on every response; off: none from conduit, the backend's passes through",
                    "edge",
                ),
                "conduit",
            ),
            d(
                c(
                    f(
                        "forwarded_for",
                        "X-Forwarded-For",
                        "enum",
                        "append: the client's entries, then its address; replace: its address only",
                        "replace",
                    ),
                    &["append", "replace"],
                ),
                "append",
            ),
            d(
                f(
                    "block_page.enabled",
                    "Block page",
                    "bool",
                    "Explain a refusal (403, 429, 503) with the URL, time and request id; off: the plain status page",
                    "false",
                ),
                "true",
            ),
            f(
                "block_page.contact",
                "Block page contact",
                "text",
                "Shown on the block page: an email address, an https:// URL or text",
                "security@example.com",
            ),
            d(
                c(
                    f(
                        "block_page.language",
                        "Block page language",
                        "enum",
                        "auto: from the browser's Accept-Language",
                        "id",
                    ),
                    LANGUAGES,
                ),
                "auto",
            ),
            f(
                "block_page.template",
                "Block page template",
                "path",
                "An HTML file of your own instead of the built-in page",
                "/etc/conduit/blocked.html",
            ),
        ],
    },
    Single {
        id: "listen",
        title: "Listeners",
        path: "listen",
        about: "Addresses conduit accepts connections on (changes need a restart)",
        fields: &[
            f(
                "http",
                "HTTP addresses",
                "list",
                "host:port, e.g. 0.0.0.0:80 or [::]:80",
                "[\"0.0.0.0:80\"]",
            ),
            f(
                "https",
                "HTTPS addresses",
                "list",
                "host:port, e.g. 0.0.0.0:443",
                "[\"0.0.0.0:443\"]",
            ),
            d(
                f(
                    "h2c",
                    "HTTP/2 without TLS",
                    "bool",
                    "Prior-knowledge HTTP/2 on the HTTP addresses, next to HTTP/1.1",
                    "true",
                ),
                "false",
            ),
            d(
                f(
                    "http1_pipelining",
                    "HTTP/1.1 pipelining",
                    "bool",
                    "Answer requests sent before the previous response, in order",
                    "true",
                ),
                "false",
            ),
            d(
                f(
                    "h2_websocket",
                    "WebSocket over HTTP/2",
                    "bool",
                    "Browsers open WebSockets as streams of their HTTP/2 connection (RFC 8441); upstreams still get HTTP/1.1 upgrades",
                    "true",
                ),
                "false",
            ),
            f(
                "proxy_protocol.listeners",
                "PROXY protocol on",
                "list",
                "Addresses above that receive the PROXY protocol from a layer-4 load balancer",
                "[\"0.0.0.0:443\"]",
            ),
            f(
                "proxy_protocol.trusted",
                "PROXY protocol from",
                "list",
                "Load balancers allowed to send it (CIDRs)",
                "[10.0.0.0/8]",
            ),
            d(
                f(
                    "proxy_protocol.timeout",
                    "PROXY header timeout",
                    "duration",
                    "How long the header may take",
                    "3s",
                ),
                "5s",
            ),
            d(
                f(
                    "tcp_keepalive.idle",
                    "TCP keepalive idle",
                    "duration",
                    "Idle time before the first probe; set any keepalive field to turn probes on",
                    "30s",
                ),
                "60s",
            ),
            d(
                f(
                    "tcp_keepalive.interval",
                    "TCP keepalive interval",
                    "duration",
                    "Between probes",
                    "5s",
                ),
                "10s",
            ),
            d(
                f(
                    "tcp_keepalive.count",
                    "TCP keepalive probes",
                    "int",
                    "Unanswered probes before the connection is dropped",
                    "3",
                ),
                "6",
            ),
            d(
                f(
                    "tcp_keepalive.user_timeout",
                    "TCP user timeout",
                    "duration",
                    "Unacknowledged data drops the connection after this long; 0s: the system's",
                    "30s",
                ),
                "0s",
            ),
        ],
    },
    Single {
        id: "tls",
        title: "TLS and ACME",
        path: "tls",
        about: "The fallback certificate and automatic certificates (Let's Encrypt)",
        fields: &[
            f(
                "default_cert",
                "Default certificate",
                "cert",
                "Served when the SNI matches no site; without it such handshakes fail",
                "wild",
            ),
            d(
                f(
                    "watch_interval",
                    "Watch interval",
                    "duration",
                    "How often certificate, configuration and file changes are checked",
                    "30s",
                ),
                "60s",
            ),
            f(
                "acme_webroot",
                "ACME webroot",
                "path",
                "Directory served at /.well-known/acme-challenge/ on every host (for another ACME client)",
                "/var/www/acme",
            ),
            d(
                f(
                    "acme.directory",
                    "ACME directory",
                    "text",
                    "letsencrypt, letsencrypt-staging, or a directory URL",
                    "letsencrypt-staging",
                ),
                "letsencrypt",
            ),
            f(
                "acme.email",
                "ACME email",
                "text",
                "Contact for expiry notices; set any ACME field to turn ACME on for sites with acme on",
                "admin@example.com",
            ),
            d(
                f(
                    "acme.storage",
                    "ACME storage",
                    "path",
                    "Where the account and certificates are kept",
                    "/var/lib/conduit/acme",
                ),
                "/var/lib/conduit/acme",
            ),
            f(
                "acme.ca_file",
                "ACME CA file",
                "path",
                "PEM CA of a private ACME server",
                "/etc/conduit/acme-ca.pem",
            ),
            f(
                "acme.profile",
                "ACME profile",
                "text",
                "Certificate profile the server offers, e.g. shortlived",
                "shortlived",
            ),
            f(
                "acme.renew_before",
                "Renew before",
                "duration",
                "Renew this long before expiry; a third of the lifetime by default",
                "30d",
            ),
        ],
    },
    Single {
        id: "real_ip",
        title: "Client address",
        path: "real_ip",
        about: "Which proxies in front of conduit may say who the client is",
        fields: &[
            d(
                f(
                    "header",
                    "Header",
                    "text",
                    "Header carrying the client address, read only from trusted peers",
                    "CF-Connecting-IP",
                ),
                "X-Real-IP",
            ),
            f(
                "trusted",
                "Trusted proxies",
                "list",
                "CIDRs, or cloudflare for Cloudflare's published ranges",
                "[cloudflare]",
            ),
            d(
                f(
                    "recursive",
                    "Recursive",
                    "bool",
                    "Walk a comma-separated header from the right, skipping trusted addresses",
                    "false",
                ),
                "true",
            ),
        ],
    },
    Single {
        id: "crowdsec",
        title: "CrowdSec",
        path: "crowdsec",
        about: "Decisions from the CrowdSec local API for sites with the crowdsec plugin; on while any field is set",
        fields: &[
            f(
                "lapi_url",
                "Local API URL",
                "text",
                "CrowdSec's LAPI, e.g. http://127.0.0.1:8080",
                "http://127.0.0.1:8080",
            ),
            f(
                "api_key",
                "Bouncer key",
                "secret",
                "From cscli bouncers add conduit; or a file below",
                "abc123",
            ),
            f(
                "api_key_file",
                "Bouncer key file",
                "path",
                "A file holding the key",
                "/etc/conduit/crowdsec.key",
            ),
            d(
                f(
                    "update_interval",
                    "Update interval",
                    "duration",
                    "How often new and expired decisions are pulled",
                    "5s",
                ),
                "10s",
            ),
            f(
                "origins",
                "Origins",
                "list",
                "Only decisions from these origins (crowdsec, cscli, CAPI, lists)",
                "[crowdsec, cscli]",
            ),
            f(
                "scenarios_containing",
                "Scenarios containing",
                "list",
                "Only decisions whose scenario contains one of these",
                "[http]",
            ),
            f(
                "scenarios_not_containing",
                "Scenarios not containing",
                "list",
                "Leave out decisions whose scenario contains one of these",
                "[ssh]",
            ),
            d(
                f(
                    "drop_connections",
                    "Drop connections",
                    "bool",
                    "Close connections from banned addresses before TLS or HTTP, for every site",
                    "true",
                ),
                "false",
            ),
            f(
                "ca_file",
                "CA file",
                "path",
                "PEM CA for an https:// LAPI or AppSec URL",
                "/etc/conduit/crowdsec-ca.pem",
            ),
            f(
                "ban_page",
                "Ban page",
                "path",
                "HTML returned with 403 to banned clients; a built-in page by default",
                "/etc/conduit/banned.html",
            ),
            f(
                "appsec.url",
                "AppSec URL",
                "text",
                "The AppSec component (WAF) for sites with crowdsec appsec on; set any AppSec field to turn it on",
                "http://127.0.0.1:7422",
            ),
            d(
                f(
                    "appsec.timeout",
                    "AppSec timeout",
                    "duration",
                    "How long one inspection may take",
                    "500ms",
                ),
                "200ms",
            ),
            d(
                c(
                    f(
                        "appsec.failure_action",
                        "When AppSec fails",
                        "enum",
                        "allow: let the request through; block: refuse it",
                        "block",
                    ),
                    &["allow", "block"],
                ),
                "allow",
            ),
            d(
                f(
                    "appsec.body_limit",
                    "AppSec body limit",
                    "size",
                    "Request bodies sent for inspection up to this size",
                    "128k",
                ),
                "64k",
            ),
            f(
                "admin_credentials_file",
                "Machine credentials file",
                "path",
                "YAML with login and password, for banning and unbanning from the console",
                "/etc/crowdsec/local_api_credentials.yaml",
            ),
            f(
                "whitelist_file",
                "Allowlist file",
                "path",
                "CrowdSec allowlist YAML the console edits",
                "/etc/crowdsec/parsers/s02-enrich/whitelist.yaml",
            ),
        ],
    },
    Single {
        id: "default_site",
        title: "Unknown hosts",
        path: "default_site",
        about: "What a request for a host no site has gets",
        fields: &[
            f(
                "page",
                "Page",
                "path",
                "HTML file returned with 200 for GET and HEAD; 404 otherwise",
                "/srv/default/index.html",
            ),
            d(
                f(
                    "close",
                    "Close the connection",
                    "bool",
                    "Close without an answer (nginx's return 444); ACME challenges are still answered",
                    "true",
                ),
                "false",
            ),
            f(
                "hosts",
                "Only for these hosts",
                "list",
                "Only these get the page (exact, or *.example.com for subdomains); other unknown hosts get no answer, as with close",
                "[intra.example.com, \"*.example.com\"]",
            ),
        ],
    },
    Single {
        id: "access_log",
        title: "Access log",
        path: "access_log",
        about: "One JSON line per request (changes need a restart)",
        fields: &[
            f(
                "path",
                "File",
                "path",
                "Off when empty",
                "/var/log/conduit/access.log",
            ),
            d(
                f(
                    "queue_capacity",
                    "Queue",
                    "int",
                    "Lines buffered before new ones are dropped (counted)",
                    "131072",
                ),
                "65536",
            ),
        ],
    },
    Single {
        id: "resolver",
        title: "DNS resolver",
        path: "resolver",
        about: "DNS servers for backend host names instead of the system resolver",
        fields: &[
            f(
                "addresses",
                "Servers",
                "list",
                "ip or ip:port, asked in order; the system resolver when empty",
                "[1.1.1.1, 8.8.8.8]",
            ),
            d(
                f(
                    "timeout",
                    "Timeout",
                    "duration",
                    "How long one server gets to answer",
                    "1s",
                ),
                "2s",
            ),
            d(
                f(
                    "ipv6",
                    "IPv6",
                    "bool",
                    "Ask for IPv6 addresses besides IPv4",
                    "false",
                ),
                "true",
            ),
        ],
    },
    Single {
        id: "server",
        title: "Server",
        path: "server",
        about: "Process settings (changes need a restart)",
        fields: &[
            d(
                f(
                    "threads",
                    "Worker threads",
                    "int",
                    "Shared by every listener",
                    "4",
                ),
                "2",
            ),
            d(
                f(
                    "work_stealing",
                    "Work stealing",
                    "bool",
                    "One runtime whose threads share work: evens out a few heavy connections, slower for many ordinary ones",
                    "true",
                ),
                "false",
            ),
            d(
                f(
                    "upstream_keepalive_pool_size",
                    "Upstream keepalive pool",
                    "int",
                    "Idle backend connections kept per worker thread",
                    "256",
                ),
                "128",
            ),
            d(
                f(
                    "client_header_timeout",
                    "Client header timeout",
                    "duration",
                    "How long a new connection may wait before its request header is in",
                    "30s",
                ),
                "60s",
            ),
            d(
                f(
                    "write_buffer",
                    "Write buffer",
                    "size",
                    "Per connection; 0: unbuffered",
                    "32k",
                ),
                "16k",
            ),
            d(
                f(
                    "shutdown_grace",
                    "Shutdown grace",
                    "duration",
                    "How long a stopping or replaced process finishes requests in flight",
                    "30s",
                ),
                "60s",
            ),
            d(
                f(
                    "shutdown_timeout",
                    "Shutdown timeout",
                    "duration",
                    "Extra time for workers to wind down",
                    "10s",
                ),
                "5s",
            ),
            d(
                f(
                    "transparent_huge_pages",
                    "Transparent huge pages",
                    "bool",
                    "About 1% faster for roughly double the idle memory",
                    "true",
                ),
                "false",
            ),
            d(
                f(
                    "pid_file",
                    "PID file",
                    "path",
                    "",
                    "/run/conduit/conduit.pid",
                ),
                "/run/conduit/conduit.pid",
            ),
            d(
                f(
                    "upgrade_sock",
                    "Upgrade socket",
                    "path",
                    "Hands the listeners to a new process on upgrade",
                    "/run/conduit/upgrade.sock",
                ),
                "/run/conduit/upgrade.sock",
            ),
            f(
                "error_log",
                "Error log",
                "path",
                "Where stderr goes once daemonized",
                "/var/log/conduit/error.log",
            ),
        ],
    },
    Single {
        id: "management",
        title: "Console and sessions",
        path: "admin.management",
        about: "Sign-in, sessions and history (the admin listener and database stay in the file; changes need a restart)",
        fields: &[
            d(
                c(
                    f(
                        "password_login",
                        "Password sign-in",
                        "enum",
                        "loopback: only through a tunnel to the admin listener; off: single sign-on only",
                        "loopback",
                    ),
                    &["on", "loopback", "off"],
                ),
                "on",
            ),
            d(
                f(
                    "session_lifetime",
                    "Session lifetime",
                    "duration",
                    "A session ends this long after sign-in",
                    "8h",
                ),
                "12h",
            ),
            d(
                f(
                    "session_idle_timeout",
                    "Idle timeout",
                    "duration",
                    "A session unused this long ends",
                    "15m",
                ),
                "30m",
            ),
            f(
                "public_url",
                "Public URL",
                "text",
                "The console's address behind a reverse proxy, e.g. https://edge.example.com",
                "https://edge.example.com",
            ),
            f(
                "allowed_hosts",
                "Allowed hosts",
                "list",
                "Host names the console answers on besides the listener's address",
                "[edge.example.com]",
            ),
            d(
                c(
                    f(
                        "monitoring",
                        "Metrics and status",
                        "enum",
                        "open: without signing in; authenticated: a viewer session or token",
                        "authenticated",
                    ),
                    &["open", "authenticated"],
                ),
                "open",
            ),
            d(
                c(
                    f(
                        "config_ownership",
                        "File ownership",
                        "enum",
                        "shared: edits to the file apply too; exclusive: only the console and CLI change it",
                        "exclusive",
                    ),
                    &["shared", "exclusive"],
                ),
                "shared",
            ),
            d(
                f(
                    "audit_retention",
                    "Audit retention",
                    "duration",
                    "Audit records older than this are removed",
                    "90d",
                ),
                "365d",
            ),
            d(
                f(
                    "revision_retention",
                    "Revisions kept",
                    "int",
                    "Older configuration revisions are removed",
                    "100",
                ),
                "200",
            ),
        ],
    },
];

fn fields(list: &[Field]) -> Value {
    Value::Array(
        list.iter()
            .map(|x| {
                json!({
                    "key": x.key,
                    "label": x.label,
                    "type": x.kind,
                    "help": x.help,
                    "default": x.default,
                    "choices": x.choices,
                    "required": x.required,
                    "example": x.example,
                })
            })
            .collect(),
    )
}

/// `GET /api/v1/config/schema`.
pub fn json() -> Value {
    json!({
        "sections": [
            {
                "id": "site",
                "title": "Site",
                "list": "sites",
                "item": "sites[id={id}]",
                "fields": fields(SITE),
                "elsewhere": [],
            },
            {
                "id": "upstream",
                "title": "Upstream pool",
                "map": "upstreams",
                "item": "upstreams.{id}",
                "fields": fields(POOL),
                "elsewhere": [],
            },
            {
                "id": "certificate",
                "title": "Certificate",
                "list": "tls.certs",
                "item": "tls.certs[name={id}]",
                "fields": fields(CERT),
                "elsewhere": ["tls.acme", "tls.default_cert"],
            },
        ],
        "settings": SINGLES.iter().map(|x| json!({
            "id": x.id,
            "title": x.title,
            "about": x.about,
            "single": x.path,
            "item": x.path,
            "fields": fields(x.fields),
            "elsewhere": [],
        })).collect::<Vec<_>>(),
        "notes": "Changes go through validate, review and apply like any other; keys these forms do not show are kept as written.",
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A value as YAML text for a nested key (`a.b: v` → `a: { b: v }`).
    fn line(key: &str, example: &str) -> String {
        match key.split_once('.') {
            Some((a, b)) => format!("{a}: {{ {} }}", line(b, example)),
            None => format!("{key}: {example}"),
        }
    }

    #[test]
    fn every_field_is_read_by_the_configuration() {
        let base = "listen:\n  http: [\"127.0.0.1:8080\"]\ntls:\n  certs: [{ name: wild, cert: /x.crt, key: /x.key }]\n";
        // Each field alone, so one unknown key cannot hide behind another.
        for x in SITE {
            if matches!(x.key, "id" | "hosts") {
                continue;
            }
            let doc = format!(
                "{base}sites:\n  - id: s\n    hosts: [s.test]\n    {}\n",
                line(x.key, x.example)
            );
            crate::config::parse(&doc).unwrap_or_else(|e| panic!("site.{}: {e}", x.key));
        }
        for x in POOL {
            let mut pool = format!("backends: [http://127.0.0.1:1], {}", line(x.key, x.example));
            if x.key == "backends" {
                pool = line(x.key, x.example);
            }
            if x.key == "hash_key" {
                pool.push_str(", balance: hash");
            }
            let doc = format!(
                "{base}upstreams:\n  p: {{ {pool} }}\nsites:\n  - id: s\n    hosts: [s.test]\n    upstream: p\n"
            );
            crate::config::parse(&doc).unwrap_or_else(|e| panic!("upstream.{}: {e}", x.key));
        }
        let cert = CERT
            .iter()
            .map(|x| line(x.key, x.example))
            .collect::<Vec<_>>()
            .join(", ");
        let doc = format!("listen:\n  http: [\"127.0.0.1:8080\"]\ntls:\n  certs: [{{ {cert} }}]\n");
        crate::config::parse(&doc).unwrap_or_else(|e| panic!("certificate: {e}"));
        // The sections that exist once, each field alone, merged into what the base has.
        for sec in SINGLES {
            for x in sec.fields {
                let full = format!("{}.{}", sec.path, x.key);
                let (top, rest) = full.split_once('.').unwrap();
                let keep = match top {
                    "listen" if rest != "http" => "http: [\"127.0.0.1:8080\"], ",
                    "tls" => "certs: [{ name: wild, cert: /x.crt, key: /x.key }], ",
                    _ => "",
                };
                let mut doc = String::new();
                if top != "listen" {
                    doc.push_str("listen:\n  http: [\"127.0.0.1:8080\"]\n");
                }
                if top != "tls" {
                    doc.push_str("tls:\n  certs: [{ name: wild, cert: /x.crt, key: /x.key }]\n");
                }
                // Keys a sub-section cannot do without come along with any of its fields.
                let inner = if let Some(k) = rest.strip_prefix("proxy_protocol.") {
                    let mut parts = Vec::new();
                    if k != "listeners" {
                        parts.push("listeners: [\"127.0.0.1:8080\"]".to_string());
                    }
                    if k != "trusted" {
                        parts.push("trusted: [10.0.0.0/8]".to_string());
                    }
                    parts.push(format!("{k}: {}", x.example));
                    format!("proxy_protocol: {{ {} }}", parts.join(", "))
                } else if top == "resolver" && rest != "addresses" {
                    format!("addresses: [1.1.1.1], {}", line(rest, x.example))
                } else {
                    line(rest, x.example)
                };
                doc.push_str(&format!("{top}: {{ {keep}{inner} }}\n"));
                crate::config::parse(&doc).unwrap_or_else(|e| panic!("{full}: {e}\n{doc}"));
            }
        }
        // And something conduit does not know is refused, so the test can fail.
        let doc = format!("{base}sites:\n  - id: s\n    hosts: [s.test]\n    no_such_key: 1\n");
        assert!(crate::config::parse(&doc).is_err());
    }

    #[test]
    fn choices_are_complete_and_defaults_among_them() {
        for x in SITE
            .iter()
            .chain(POOL)
            .chain(CERT)
            .chain(SINGLES.iter().flat_map(|s| s.fields))
        {
            if x.kind == "enum" {
                assert!(!x.choices.is_empty(), "{}", x.key);
                assert!(
                    x.default.is_none_or(|d| x.choices.contains(&d)),
                    "{}",
                    x.key
                );
                assert!(x.choices.contains(&x.example), "{}", x.key);
            }
        }
    }
}
