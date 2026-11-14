//! What the console's forms may edit: sites, upstream pools and TLS certificates, field by
//! field, with types, choices, defaults and help. Everything else (plugins, files, mTLS, the
//! server and listener sections) stays in the document editor, and the forms say so.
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
        "A pool from upstreams, or a URL such as http://10.0.0.1:3000; empty for a site that only serves files",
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
    f(
        "max_body_size",
        "Body limit",
        "size",
        "Largest request body, e.g. 10m; unlimited when empty",
        "10m",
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
        "Overrides real_ip.header for this site, e.g. CF-Connecting-IP; a site's own real_ip (trusted proxies, or false) is edited in the YAML",
        "CF-Connecting-IP",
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
                "elsewhere": ["plugins", "files", "mtls", "cache.match", "real_ip"],
            },
            {
                "id": "upstream",
                "title": "Upstream pool",
                "map": "upstreams",
                "item": "upstreams.{id}",
                "fields": fields(POOL),
                "elsewhere": ["health_check.host", "health_check.expect", "http2_max_streams"],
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
        // And something conduit does not know is refused, so the test can fail.
        let doc = format!("{base}sites:\n  - id: s\n    hosts: [s.test]\n    no_such_key: 1\n");
        assert!(crate::config::parse(&doc).is_err());
    }

    #[test]
    fn choices_are_complete_and_defaults_among_them() {
        for x in SITE.iter().chain(POOL).chain(CERT) {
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
