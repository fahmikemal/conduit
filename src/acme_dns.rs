//! DNS-01 for ACME (`tls.acme.dns`): the answer to each challenge is a TXT record at
//! `_acme-challenge.<name>`, created through the DNS provider's API (Cloudflare). conduit
//! then asks the zone's own name servers until every one of them answers it, tells the CA to
//! look, and removes the records once the order is done, however it ends. DNS-01 is the only
//! way to prove a wildcard name, and it works for names the CA cannot reach over HTTP.

use std::net::SocketAddr;
use std::time::{Duration, Instant};

use bytes::Bytes;
use http::{HeaderName, HeaderValue, Method, Uri, header};
use log::{info, warn};
use serde_json::{Value, json};

use crate::config::AcmeDns;
use crate::httpc;

pub const CLOUDFLARE_API: &str = "https://api.cloudflare.com/client/v4";
const HTTP_TIMEOUT: Duration = Duration::from_secs(30);
const MAX_RESPONSE: usize = 1 << 20;
/// Between two looks at the name servers.
const POLL: Duration = Duration::from_secs(2);
const DNS_TIMEOUT: Duration = Duration::from_secs(3);

/// `tls.acme.dns` as the ACME service uses it; rebuilt with every reload.
pub struct DnsPlan {
    pub api: String,
    pub token: String,
    /// Servers to ask instead of the zone's own name servers.
    pub nameservers: Vec<SocketAddr>,
    pub propagation_timeout: Duration,
}

impl std::fmt::Debug for DnsPlan {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DnsPlan")
            .field("api", &self.api)
            .field("nameservers", &self.nameservers)
            .field("propagation_timeout", &self.propagation_timeout)
            .finish_non_exhaustive()
    }
}

/// Checks `tls.acme.dns` and reads the token.
pub fn plan(d: &AcmeDns) -> Result<DnsPlan, String> {
    if d.provider != "cloudflare" {
        return Err(format!(
            "tls.acme.dns.provider {:?}: only cloudflare is supported",
            d.provider
        ));
    }
    let token = std::fs::read_to_string(&d.api_token_file)
        .map_err(|e| format!("tls.acme.dns.api_token_file {}: {e}", d.api_token_file))?
        .trim()
        .to_string();
    if token.is_empty() || token.contains(char::is_whitespace) {
        return Err(format!(
            "tls.acme.dns.api_token_file {}: expected one token",
            d.api_token_file
        ));
    }
    let api = d
        .api_url
        .as_deref()
        .unwrap_or(CLOUDFLARE_API)
        .trim_end_matches('/')
        .to_string();
    let uri: Uri = api
        .parse()
        .map_err(|_| format!("tls.acme.dns.api_url {api:?} is not a URL"))?;
    let loopback = uri.host().is_some_and(|h| {
        h == "localhost"
            || h.parse::<std::net::IpAddr>()
                .is_ok_and(|ip| ip.is_loopback())
    });
    match uri.scheme_str() {
        Some("https") => {}
        // The token must not cross a network in the clear.
        Some("http") if loopback => {}
        _ => {
            return Err(format!(
                "tls.acme.dns.api_url {api:?} must be an https:// URL"
            ));
        }
    }
    let mut nameservers = Vec::with_capacity(d.nameservers.len());
    for n in &d.nameservers {
        let addr = n
            .parse::<SocketAddr>()
            .or_else(|_| {
                n.parse::<std::net::IpAddr>()
                    .map(|ip| SocketAddr::new(ip, 53))
            })
            .map_err(|_| {
                format!("tls.acme.dns.nameservers: {n:?} is not an address (ip or ip:port)")
            })?;
        nameservers.push(addr);
    }
    if d.propagation_timeout.0 < Duration::from_secs(5) {
        return Err("tls.acme.dns.propagation_timeout must be at least 5s".into());
    }
    Ok(DnsPlan {
        api,
        token,
        nameservers,
        propagation_timeout: d.propagation_timeout.0,
    })
}

/// The name of the TXT record that answers the challenge for `host` (`*.` dropped: a
/// wildcard is proven at its parent).
pub fn record_name(host: &str) -> String {
    format!("_acme-challenge.{}", host.trim_start_matches("*."))
}

// ---------------------------------------------------------------------------------------
// Cloudflare

struct Zone {
    id: String,
    name: String,
    name_servers: Vec<String>,
}

struct Cloudflare<'a> {
    http: httpc::Client,
    plan: &'a DnsPlan,
}

impl<'a> Cloudflare<'a> {
    fn new(plan: &'a DnsPlan) -> Cloudflare<'a> {
        Cloudflare {
            http: httpc::Client::new(None, HTTP_TIMEOUT, MAX_RESPONSE, 0),
            plan,
        }
    }

    /// One API call; the `result` of a successful answer.
    async fn call(&self, method: Method, path: &str, body: Option<Value>) -> Result<Value, String> {
        let uri: Uri = format!("{}{path}", self.plan.api)
            .parse()
            .map_err(|e| format!("Cloudflare URL: {e}"))?;
        let auth = HeaderValue::from_str(&format!("Bearer {}", self.plan.token))
            .map_err(|_| "Cloudflare token is not a valid header value".to_string())?;
        let mut headers: Vec<(HeaderName, HeaderValue)> = vec![
            (header::AUTHORIZATION, auth),
            (header::ACCEPT, HeaderValue::from_static("application/json")),
        ];
        let body = match body {
            Some(v) => {
                headers.push((
                    header::CONTENT_TYPE,
                    HeaderValue::from_static("application/json"),
                ));
                Bytes::from(v.to_string())
            }
            None => Bytes::new(),
        };
        let what = format!("Cloudflare {method} {path}");
        let reply = self
            .http
            .send(method, &uri, &headers, body, false)
            .await
            .map_err(|e| format!("{what}: {e}"))?;
        let v: Value = serde_json::from_slice(&reply.body).map_err(|_| {
            format!(
                "{what}: HTTP {} without a JSON answer",
                reply.status.as_u16()
            )
        })?;
        if reply.status.is_success() && v["success"].as_bool() == Some(true) {
            return Ok(v["result"].clone());
        }
        let errors: Vec<String> = v["errors"]
            .as_array()
            .map(|a| {
                a.iter()
                    .map(|e| match (e["code"].as_i64(), e["message"].as_str()) {
                        (Some(c), Some(m)) => format!("{m} ({c})"),
                        (_, Some(m)) => m.to_string(),
                        _ => e.to_string(),
                    })
                    .collect()
            })
            .unwrap_or_default();
        Err(format!(
            "{what}: HTTP {}{}",
            reply.status.as_u16(),
            if errors.is_empty() {
                String::new()
            } else {
                format!(": {}", errors.join("; "))
            }
        ))
    }

    /// The zone holding `name`: the longest suffix of it that is a zone of the account.
    async fn zone(&self, name: &str) -> Result<Zone, String> {
        let labels: Vec<&str> = name.split('.').collect();
        for i in 0..labels.len().saturating_sub(1) {
            let candidate = labels[i..].join(".");
            let found = self
                .call(Method::GET, &format!("/zones?name={candidate}"), None)
                .await?;
            if let Some(z) = found.as_array().and_then(|a| a.first()) {
                let id = z["id"].as_str().unwrap_or_default().to_string();
                if id.is_empty() {
                    continue;
                }
                return Ok(Zone {
                    id,
                    name: z["name"].as_str().unwrap_or(&candidate).to_string(),
                    name_servers: z["name_servers"]
                        .as_array()
                        .map(|a| {
                            a.iter()
                                .filter_map(|s| s.as_str().map(str::to_string))
                                .collect()
                        })
                        .unwrap_or_default(),
                });
            }
        }
        Err(format!(
            "no Cloudflare zone of this token holds {name} (the token needs Zone → Zone → Read)"
        ))
    }

    async fn add_txt(&self, zone: &Zone, name: &str, value: &str) -> Result<String, String> {
        let body = json!({
            "type": "TXT",
            "name": name,
            // A quoted character string (RFC 1035), as the API asks.
            "content": format!("\"{value}\""),
            "ttl": 60,
            "comment": "ACME challenge (conduit); removed when the order ends",
        });
        let r = self
            .call(
                Method::POST,
                &format!("/zones/{}/dns_records", zone.id),
                Some(body),
            )
            .await?;
        r["id"]
            .as_str()
            .map(str::to_string)
            .ok_or_else(|| format!("Cloudflare created {name} without an id"))
    }

    async fn remove(&self, zone: &str, id: &str) -> Result<(), String> {
        self.call(
            Method::DELETE,
            &format!("/zones/{zone}/dns_records/{id}"),
            None,
        )
        .await
        .map(drop)
    }
}

// ---------------------------------------------------------------------------------------
// Publishing

/// The TXT records of one order. `remove` must be awaited once the order ends.
pub struct Records<'a> {
    cf: Cloudflare<'a>,
    /// (zone id, record id, record name).
    created: Vec<(String, String, String)>,
    /// (record name, value) still to be seen on every server.
    want: Vec<(String, String)>,
    /// Where to look for them.
    servers: Vec<SocketAddr>,
    zones: Vec<Zone>,
}

impl<'a> Records<'a> {
    pub fn new(plan: &'a DnsPlan) -> Records<'a> {
        Records {
            cf: Cloudflare::new(plan),
            created: Vec::new(),
            want: Vec::new(),
            servers: plan.nameservers.clone(),
            zones: Vec::new(),
        }
    }

    /// Publish `value` for the challenge of `host`.
    pub async fn add(&mut self, host: &str, value: &str) -> Result<(), String> {
        let name = record_name(host);
        let base = host.trim_start_matches("*.");
        // Most names of one certificate share a zone: ask the API once for it.
        let known = self
            .zones
            .iter()
            .position(|z| base == z.name || base.ends_with(&format!(".{}", z.name)));
        let zone = match known {
            Some(i) => &self.zones[i],
            None => {
                let zone = self.cf.zone(base).await?;
                if self.cf.plan.nameservers.is_empty() {
                    self.add_zone_servers(&zone).await?;
                }
                self.zones.push(zone);
                self.zones.last().expect("just pushed")
            }
        };
        let id = self.cf.add_txt(zone, &name, value).await?;
        info!("ACME: TXT {name} published in zone {}", zone.name);
        self.created.push((zone.id.clone(), id, name.clone()));
        self.want.push((name, value.to_string()));
        Ok(())
    }

    /// The zone's own name servers, which the CA's resolvers end up asking.
    async fn add_zone_servers(&mut self, zone: &Zone) -> Result<(), String> {
        if zone.name_servers.is_empty() {
            return Err(format!(
                "Cloudflare names no name servers for zone {}; set tls.acme.dns.nameservers",
                zone.name
            ));
        }
        for ns in &zone.name_servers {
            let addrs: Vec<SocketAddr> = tokio::net::lookup_host((ns.as_str(), 53))
                .await
                .map_err(|e| format!("name server {ns}: {e}"))?
                .collect();
            // IPv4 where there is any: a host without an IPv6 route would wait in vain.
            let v4: Vec<SocketAddr> = addrs.iter().copied().filter(SocketAddr::is_ipv4).collect();
            let pick = if v4.is_empty() { addrs } else { v4 };
            if let Some(a) = pick.first()
                && !self.servers.contains(a)
            {
                self.servers.push(*a);
            }
        }
        Ok(())
    }

    /// Wait until every server answers every record, or the propagation timeout passes.
    pub async fn wait_visible(&self) -> Result<(), String> {
        let deadline = Instant::now() + self.cf.plan.propagation_timeout;
        loop {
            let mut missing = Vec::new();
            for &server in &self.servers {
                for (name, value) in &self.want {
                    let n = name.clone();
                    let seen = tokio::task::spawn_blocking(move || {
                        crate::dns::txt_at(server, DNS_TIMEOUT, &n)
                    })
                    .await
                    .map_err(|e| e.to_string())?;
                    match seen {
                        Ok(texts) if texts.iter().any(|t| t == value) => {}
                        Ok(_) => missing.push(format!("{name} on {server}")),
                        Err(e) => missing.push(format!("{name} on {server} ({e})")),
                    }
                }
            }
            if missing.is_empty() {
                return Ok(());
            }
            if Instant::now() + POLL > deadline {
                return Err(format!(
                    "TXT records not visible after {}s: {}",
                    self.cf.plan.propagation_timeout.as_secs(),
                    missing.join(", ")
                ));
            }
            tokio::time::sleep(POLL).await;
        }
    }

    /// Remove every record this order created; failures are logged, not returned, so they
    /// never hide the order's own outcome.
    pub async fn remove(self) {
        for (zone, id, name) in &self.created {
            if let Err(e) = self.cf.remove(zone, id).await {
                warn!("ACME: could not remove TXT {name}: {e}");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader, Read, Write};
    use std::sync::{Arc, Mutex};

    /// A Cloudflare API on 127.0.0.1: zone `example.com`, records kept in memory. Every
    /// request is logged as "METHOD path auth".
    fn mock_api(
        log: Arc<Mutex<Vec<String>>>,
        records: Arc<Mutex<Vec<(String, String)>>>,
    ) -> String {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                let mut parts = line.split_whitespace();
                let method = parts.next().unwrap_or_default().to_string();
                let path = parts.next().unwrap_or_default().to_string();
                let (mut len, mut auth) = (0, String::new());
                loop {
                    let mut h = String::new();
                    reader.read_line(&mut h).unwrap();
                    if h == "\r\n" {
                        break;
                    }
                    let l = h.to_ascii_lowercase();
                    if let Some(v) = l.strip_prefix("content-length:") {
                        len = v.trim().parse().unwrap();
                    }
                    if l.starts_with("authorization:") {
                        auth = h["authorization:".len()..].trim().to_string();
                    }
                }
                let mut body = vec![0; len];
                reader.read_exact(&mut body).unwrap();
                log.lock().unwrap().push(format!("{method} {path} {auth}"));
                let ok = |result: Value| json!({"success": true, "errors": [], "result": result});
                let (status, answer) = if auth != "Bearer secret-token" {
                    (
                        403,
                        json!({"success": false, "errors": [{"code": 9109, "message": "Invalid access token"}]}),
                    )
                } else if method == "GET" && path == "/zones?name=example.com" {
                    (
                        200,
                        ok(json!([{"id": "z1", "name": "example.com", "name_servers": []}])),
                    )
                } else if method == "GET" && path.starts_with("/zones?name=") {
                    (200, ok(json!([])))
                } else if method == "POST" && path == "/zones/z1/dns_records" {
                    let v: Value = serde_json::from_slice(&body).unwrap();
                    let mut r = records.lock().unwrap();
                    r.push((
                        v["name"].as_str().unwrap().to_string(),
                        v["content"].as_str().unwrap().to_string(),
                    ));
                    (200, ok(json!({"id": format!("r{}", r.len())})))
                } else if method == "DELETE" && path.starts_with("/zones/z1/dns_records/") {
                    (200, ok(json!({"id": path.rsplit('/').next()})))
                } else {
                    (
                        404,
                        json!({"success": false, "errors": [{"code": 7003, "message": "No route"}]}),
                    )
                };
                let text = answer.to_string();
                let mut s = stream;
                let _ = write!(
                    s,
                    "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{text}",
                    text.len()
                );
            }
        });
        format!("http://127.0.0.1:{port}")
    }

    fn dns_cfg(api: &str, token_file: &std::path::Path, ns: &[&str]) -> AcmeDns {
        AcmeDns {
            provider: "cloudflare".into(),
            api_token_file: token_file.to_string_lossy().into_owned(),
            api_url: Some(api.into()),
            nameservers: ns.iter().map(|s| s.to_string()).collect(),
            propagation_timeout: crate::units::Dur(Duration::from_secs(5)),
        }
    }

    #[test]
    fn plan_is_checked() {
        let dir = std::env::temp_dir().join(format!("conduit-acme-dns-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let token = dir.join("token");
        std::fs::write(&token, "secret-token\n").unwrap();
        let p = plan(&dns_cfg(
            "http://127.0.0.1:9/v4/",
            &token,
            &["192.0.2.1", "192.0.2.2:5353"],
        ))
        .unwrap();
        assert_eq!(p.token, "secret-token");
        assert_eq!(p.api, "http://127.0.0.1:9/v4");
        assert_eq!(
            p.nameservers,
            [
                "192.0.2.1:53".parse().unwrap(),
                "192.0.2.2:5353".parse().unwrap()
            ]
        );
        assert!(!format!("{p:?}").contains("secret"));
        let mut c = dns_cfg("http://api.example.net/v4", &token, &[]);
        assert!(plan(&c).unwrap_err().contains("https://"));
        c.api_url = None;
        assert_eq!(plan(&c).unwrap().api, CLOUDFLARE_API);
        c.provider = "route53".into();
        assert!(plan(&c).unwrap_err().contains("only cloudflare"));
        let mut c = dns_cfg("https://x.test", &dir.join("missing"), &[]);
        assert!(plan(&c).unwrap_err().contains("missing"));
        c.api_token_file = token.to_string_lossy().into_owned();
        c.nameservers = vec!["ns1.example.com".into()];
        assert!(plan(&c).unwrap_err().contains("not an address"));
        std::fs::write(&token, "two words").unwrap();
        c.nameservers.clear();
        assert!(plan(&c).unwrap_err().contains("one token"));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn record_names() {
        assert_eq!(
            record_name("a.example.com"),
            "_acme-challenge.a.example.com"
        );
        assert_eq!(record_name("*.example.com"), "_acme-challenge.example.com");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn publishes_waits_and_removes() {
        let log = Arc::new(Mutex::new(Vec::new()));
        let records = Arc::new(Mutex::new(Vec::new()));
        let api = mock_api(log.clone(), records.clone());
        // A name server that answers the records the API holds, as a quoted string comes
        // back unquoted from DNS.
        let held = records.clone();
        let ns = crate::dns::testserver::spawn(move |name| {
            let texts: Vec<String> = held
                .lock()
                .unwrap()
                .iter()
                .filter(|(n, _)| *n == name)
                .map(|(_, v)| v.trim_matches('"').to_string())
                .collect();
            crate::dns::testserver::Reply::Texts(texts)
        });
        let p = DnsPlan {
            api,
            token: "secret-token".into(),
            nameservers: vec![ns],
            propagation_timeout: Duration::from_secs(10),
        };
        let mut r = Records::new(&p);
        r.add("*.example.com", "v-wild").await.unwrap();
        r.add("www.example.com", "v-www").await.unwrap();
        r.wait_visible().await.unwrap();
        r.remove().await;
        let log = log.lock().unwrap().clone();
        assert!(
            log.iter().all(|l| l.ends_with("Bearer secret-token")),
            "{log:?}"
        );
        let calls: Vec<String> = log
            .iter()
            .map(|l| l.rsplitn(3, ' ').nth(2).unwrap().to_string())
            .collect();
        assert_eq!(
            calls,
            [
                // The wildcard is proven at example.com, a zone.
                "GET /zones?name=example.com",
                "POST /zones/z1/dns_records",
                // www.example.com lies in the zone already found.
                "POST /zones/z1/dns_records",
                "DELETE /zones/z1/dns_records/r1",
                "DELETE /zones/z1/dns_records/r2",
            ]
        );
        assert_eq!(
            *records.lock().unwrap(),
            [
                (
                    "_acme-challenge.example.com".to_string(),
                    "\"v-wild\"".to_string()
                ),
                (
                    "_acme-challenge.www.example.com".to_string(),
                    "\"v-www\"".to_string()
                ),
            ]
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn errors_say_what_failed() {
        let api = mock_api(Default::default(), Default::default());
        let bad = DnsPlan {
            api: api.clone(),
            token: "wrong".into(),
            nameservers: vec!["127.0.0.1:9".parse().unwrap()],
            propagation_timeout: Duration::from_secs(5),
        };
        let e = Records::new(&bad)
            .add("a.example.com", "v")
            .await
            .unwrap_err();
        assert!(
            e.contains("HTTP 403") && e.contains("Invalid access token (9109)"),
            "{e}"
        );
        let p = DnsPlan {
            token: "secret-token".into(),
            ..bad
        };
        let mut r = Records::new(&p);
        r.add("deep.www.example.com", "v").await.unwrap();
        r.remove().await;
        let e = Records::new(&p)
            .add("a.example.org", "v")
            .await
            .unwrap_err();
        assert!(
            e.contains("no Cloudflare zone") && e.contains("a.example.org"),
            "{e}"
        );
        // A record the name server never shows: the wait ends with what was missing.
        let ns = crate::dns::testserver::spawn(|_| crate::dns::testserver::Reply::Texts(vec![]));
        let p = DnsPlan {
            nameservers: vec![ns],
            ..p
        };
        let mut r = Records::new(&p);
        r.add("a.example.com", "v").await.unwrap();
        let started = Instant::now();
        let e = r.wait_visible().await.unwrap_err();
        assert!(
            started.elapsed() < Duration::from_secs(8),
            "{:?}",
            started.elapsed()
        );
        assert!(
            e.contains("_acme-challenge.a.example.com on 127.0.0.1"),
            "{e}"
        );
        r.remove().await;
    }
}
