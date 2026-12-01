//! DNS-01 for ACME (`tls.acme.dns`): the answer to each challenge is a TXT record at
//! `_acme-challenge.<name>`, published by a provider: Cloudflare's API, a DNS UPDATE (RFC 2136,
//! TSIG-signed) to the zone's primary server, or a command of the operator's. conduit then
//! asks the zone's servers until every one of them answers it, tells the CA to look, and
//! removes the records once the order is done, however it ends. DNS-01 is the only way to
//! prove a wildcard name, and it works for names the CA cannot reach over HTTP.

pub mod rfc2136;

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
/// How long an `exec` command may take.
const EXEC_TIMEOUT: Duration = Duration::from_secs(60);

/// Who publishes the records.
pub enum Provider {
    Cloudflare {
        api: String,
        token: String,
    },
    Rfc2136 {
        server: SocketAddr,
        zone: Option<String>,
        key: Option<rfc2136::TsigKey>,
    },
    Exec {
        command: Vec<String>,
    },
}

/// `tls.acme.dns` as the ACME service uses it; rebuilt with every reload.
pub struct DnsPlan {
    pub provider: Provider,
    /// Servers to ask whether a record is visible; empty: the zone's own (Cloudflare), the
    /// primary (RFC 2136).
    pub nameservers: Vec<SocketAddr>,
    pub propagation_timeout: Duration,
}

impl std::fmt::Debug for DnsPlan {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let provider = match &self.provider {
            Provider::Cloudflare { api, .. } => format!("cloudflare {api}"),
            Provider::Rfc2136 { server, zone, key } => format!(
                "rfc2136 {server} zone {zone:?} key {:?}",
                key.as_ref().map(|k| &k.name)
            ),
            Provider::Exec { command } => format!("exec {command:?}"),
        };
        f.debug_struct("DnsPlan")
            .field("provider", &provider)
            .field("nameservers", &self.nameservers)
            .field("propagation_timeout", &self.propagation_timeout)
            .finish()
    }
}

fn address(n: &str, what: &str) -> Result<SocketAddr, String> {
    n.parse::<SocketAddr>()
        .or_else(|_| {
            n.parse::<std::net::IpAddr>()
                .map(|ip| SocketAddr::new(ip, 53))
        })
        .map_err(|_| format!("tls.acme.dns.{what}: {n:?} is not an address (ip or ip:port)"))
}

/// One line of a file: a token or a secret.
fn read_one(path: &str, what: &str) -> Result<String, String> {
    let text = std::fs::read_to_string(path)
        .map_err(|e| format!("tls.acme.dns.{what} {path}: {e}"))?
        .trim()
        .to_string();
    if text.is_empty() || text.contains(char::is_whitespace) {
        return Err(format!("tls.acme.dns.{what} {path}: expected one value"));
    }
    Ok(text)
}

fn cloudflare(d: &AcmeDns) -> Result<Provider, String> {
    let file = d
        .api_token_file
        .as_deref()
        .ok_or("tls.acme.dns: cloudflare needs api_token_file")?;
    let token = read_one(file, "api_token_file")?;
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
    Ok(Provider::Cloudflare { api, token })
}

fn rfc2136_provider(d: &AcmeDns) -> Result<Provider, String> {
    let server = address(
        d.server
            .as_deref()
            .ok_or("tls.acme.dns: rfc2136 needs server, the zone's primary")?,
        "server",
    )?;
    let key = match (&d.tsig_key, &d.tsig_secret_file) {
        (Some(name), Some(file)) => {
            let alg = match d.tsig_algorithm.as_deref() {
                None => rfc2136::Alg::Sha256,
                Some(a) => rfc2136::Alg::parse(a).ok_or_else(|| {
                    format!(
                        "tls.acme.dns.tsig_algorithm {a:?}: hmac-sha256, hmac-sha384 or hmac-sha512"
                    )
                })?,
            };
            let secret = openssl::base64::decode_block(&read_one(file, "tsig_secret_file")?)
                .map_err(|_| format!("tls.acme.dns.tsig_secret_file {file}: not base64"))?;
            if secret.is_empty() {
                return Err(format!(
                    "tls.acme.dns.tsig_secret_file {file}: empty secret"
                ));
            }
            Some(rfc2136::TsigKey {
                name: name.trim_end_matches('.').to_ascii_lowercase(),
                alg,
                secret,
            })
        }
        (None, None) if d.tsig_algorithm.is_none() => None,
        _ => {
            return Err(
                "tls.acme.dns: tsig_key and tsig_secret_file go together (and tsig_algorithm with them)"
                    .into(),
            );
        }
    };
    let zone = d
        .zone
        .as_deref()
        .map(|z| z.trim_end_matches('.').to_ascii_lowercase());
    Ok(Provider::Rfc2136 { server, zone, key })
}

/// Checks `tls.acme.dns` and reads its token or secret.
pub fn plan(d: &AcmeDns) -> Result<DnsPlan, String> {
    // Settings of another provider are a mistake, not something to ignore.
    let set = |name: &'static str, on: bool| on.then_some(name);
    let cloudflare_only = [
        set("api_token_file", d.api_token_file.is_some()),
        set("api_url", d.api_url.is_some()),
    ];
    let rfc2136_only = [
        set("server", d.server.is_some()),
        set("zone", d.zone.is_some()),
        set("tsig_key", d.tsig_key.is_some()),
        set("tsig_algorithm", d.tsig_algorithm.is_some()),
        set("tsig_secret_file", d.tsig_secret_file.is_some()),
    ];
    let exec_only = [set("command", !d.command.is_empty())];
    let foreign: Vec<&str> = match d.provider.as_str() {
        "cloudflare" => rfc2136_only
            .iter()
            .chain(&exec_only)
            .flatten()
            .copied()
            .collect(),
        "rfc2136" => cloudflare_only
            .iter()
            .chain(&exec_only)
            .flatten()
            .copied()
            .collect(),
        "exec" => cloudflare_only
            .iter()
            .chain(&rfc2136_only)
            .flatten()
            .copied()
            .collect(),
        other => {
            return Err(format!(
                "tls.acme.dns.provider {other:?}: cloudflare, rfc2136 or exec"
            ));
        }
    };
    if !foreign.is_empty() {
        return Err(format!(
            "tls.acme.dns: {} not used by provider {}",
            foreign.join(", "),
            d.provider
        ));
    }
    let mut nameservers = Vec::with_capacity(d.nameservers.len());
    for n in &d.nameservers {
        nameservers.push(address(n, "nameservers")?);
    }
    let provider = match d.provider.as_str() {
        "cloudflare" => cloudflare(d)?,
        "rfc2136" => rfc2136_provider(d)?,
        _ => {
            if d.command.is_empty() {
                return Err("tls.acme.dns: exec needs command".into());
            }
            if nameservers.is_empty() {
                return Err(
                    "tls.acme.dns: exec needs nameservers, the zone's own servers, to see when \
                     a record is published"
                        .into(),
                );
            }
            Provider::Exec {
                command: d.command.clone(),
            }
        }
    };
    if d.propagation_timeout.0 < Duration::from_secs(5) {
        return Err("tls.acme.dns.propagation_timeout must be at least 5s".into());
    }
    Ok(DnsPlan {
        provider,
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
    api: &'a str,
    token: &'a str,
}

impl<'a> Cloudflare<'a> {
    fn new(api: &'a str, token: &'a str) -> Cloudflare<'a> {
        Cloudflare {
            http: httpc::Client::new(None, HTTP_TIMEOUT, MAX_RESPONSE, 0),
            api,
            token,
        }
    }

    /// One API call; the `result` of a successful answer.
    async fn call(&self, method: Method, path: &str, body: Option<Value>) -> Result<Value, String> {
        let uri: Uri = format!("{}{path}", self.api)
            .parse()
            .map_err(|e| format!("Cloudflare URL: {e}"))?;
        let auth = HeaderValue::from_str(&format!("Bearer {}", self.token))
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

/// A record created for an order, to remove when it ends.
enum Made {
    Cloudflare { zone: String, id: String },
    Rfc2136 { zone: String, value: String },
    Exec { value: String },
}

/// Run an `exec` command: `<command> add|remove <name> <value>`.
async fn run(command: &[String], action: &str, name: &str, value: &str) -> Result<(), String> {
    let what = format!("{} {action} {name}", command[0]);
    let (command, args) = (
        command.to_vec(),
        [action.to_string(), name.to_string(), value.to_string()],
    );
    let w = what.clone();
    tokio::task::spawn_blocking(move || run_blocking(&command, &args, &w))
        .await
        .map_err(|e| format!("{what}: {e}"))?
}

fn run_blocking(command: &[String], args: &[String], what: &str) -> Result<(), String> {
    use std::io::Read;
    let mut child = std::process::Command::new(&command[0])
        .args(&command[1..])
        .args(args)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .map_err(|e| format!("{what}: {e}"))?;
    // Read stderr aside, so a chatty command cannot block on a full pipe.
    let mut stderr = child.stderr.take().expect("piped");
    let reader = std::thread::spawn(move || {
        let mut text = String::new();
        let _ = stderr.read_to_string(&mut text);
        text
    });
    let deadline = Instant::now() + EXEC_TIMEOUT;
    let status = loop {
        match child.try_wait().map_err(|e| format!("{what}: {e}"))? {
            Some(status) => break status,
            None if Instant::now() >= deadline => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!(
                    "{what}: still running after {}s, killed",
                    EXEC_TIMEOUT.as_secs()
                ));
            }
            None => std::thread::sleep(Duration::from_millis(50)),
        }
    };
    let err = reader.join().unwrap_or_default();
    if status.success() {
        return Ok(());
    }
    let tail: Vec<&str> = err.lines().rev().take(3).collect();
    let tail: Vec<&str> = tail.into_iter().rev().collect();
    Err(format!(
        "{what}: {status}{}",
        if tail.is_empty() {
            String::new()
        } else {
            format!(": {}", tail.join(" / "))
        }
    ))
}

/// The TXT records of one order. `remove` must be awaited once the order ends.
pub struct Records<'a> {
    plan: &'a DnsPlan,
    cf: Option<Cloudflare<'a>>,
    /// Record name and what to remove it with.
    created: Vec<(String, Made)>,
    /// (record name, value) still to be seen on every server.
    want: Vec<(String, String)>,
    /// Where to look for them.
    servers: Vec<SocketAddr>,
    /// Cloudflare zones found for this order.
    zones: Vec<Zone>,
    /// RFC 2136 zones found for this order.
    apexes: Vec<String>,
}

/// The zone among `known` holding `name`.
fn known_zone<'z>(known: impl IntoIterator<Item = &'z str>, name: &str) -> Option<&'z str> {
    known
        .into_iter()
        .find(|z| name == *z || name.ends_with(&format!(".{z}")))
}

impl<'a> Records<'a> {
    pub fn new(plan: &'a DnsPlan) -> Records<'a> {
        let mut servers = plan.nameservers.clone();
        let cf = match &plan.provider {
            Provider::Cloudflare { api, token } => Some(Cloudflare::new(api, token)),
            Provider::Rfc2136 { server, .. } => {
                // The primary has a record as soon as it accepted the update; secondaries
                // follow with NOTIFY. List them in nameservers to wait for them too.
                if servers.is_empty() {
                    servers.push(*server);
                }
                None
            }
            Provider::Exec { .. } => None,
        };
        Records {
            plan,
            cf,
            created: Vec::new(),
            want: Vec::new(),
            servers,
            zones: Vec::new(),
            apexes: Vec::new(),
        }
    }

    /// Publish `value` for the challenge of `host`.
    pub async fn add(&mut self, host: &str, value: &str) -> Result<(), String> {
        let name = record_name(host);
        let base = host.trim_start_matches("*.");
        let made = match &self.plan.provider {
            Provider::Cloudflare { .. } => self.add_cloudflare(base, &name, value).await?,
            Provider::Rfc2136 { server, zone, key } => {
                let zone = match zone {
                    Some(z) => z.clone(),
                    None => match known_zone(self.apexes.iter().map(String::as_str), base) {
                        Some(z) => z.to_string(),
                        None => {
                            let (server, b) = (*server, base.to_string());
                            let z =
                                tokio::task::spawn_blocking(move || rfc2136::find_zone(server, &b))
                                    .await
                                    .map_err(|e| e.to_string())??;
                            self.apexes.push(z.clone());
                            z
                        }
                    },
                };
                self.update(*server, key.as_ref(), &zone, &name, value, true)
                    .await?;
                info!("ACME: TXT {name} added to zone {zone} at {server}");
                Made::Rfc2136 {
                    zone,
                    value: value.to_string(),
                }
            }
            Provider::Exec { command } => {
                run(command, "add", &name, value).await?;
                info!("ACME: TXT {name} added by {}", command[0]);
                Made::Exec {
                    value: value.to_string(),
                }
            }
        };
        self.created.push((name.clone(), made));
        self.want.push((name, value.to_string()));
        Ok(())
    }

    async fn update(
        &self,
        server: SocketAddr,
        key: Option<&rfc2136::TsigKey>,
        zone: &str,
        name: &str,
        value: &str,
        add: bool,
    ) -> Result<(), String> {
        // The key is borrowed by a blocking task: hand it over by value.
        let key = key.map(|k| rfc2136::TsigKey {
            name: k.name.clone(),
            alg: k.alg,
            secret: k.secret.clone(),
        });
        let (zone, name, value) = (zone.to_string(), name.to_string(), value.to_string());
        tokio::task::spawn_blocking(move || {
            rfc2136::update(server, key.as_ref(), &zone, &name, &value, add)
        })
        .await
        .map_err(|e| e.to_string())?
    }

    async fn add_cloudflare(
        &mut self,
        base: &str,
        name: &str,
        value: &str,
    ) -> Result<Made, String> {
        let cf = self.cf.as_ref().expect("a Cloudflare plan");
        // Most names of one certificate share a zone: ask the API once for it.
        let known = self
            .zones
            .iter()
            .position(|z| base == z.name || base.ends_with(&format!(".{}", z.name)));
        let i = match known {
            Some(i) => i,
            None => {
                let zone = cf.zone(base).await?;
                if self.plan.nameservers.is_empty() {
                    let servers = zone_servers(&zone).await?;
                    for a in servers {
                        if !self.servers.contains(&a) {
                            self.servers.push(a);
                        }
                    }
                }
                self.zones.push(zone);
                self.zones.len() - 1
            }
        };
        let zone = &self.zones[i];
        let cf = self.cf.as_ref().expect("a Cloudflare plan");
        let id = cf.add_txt(zone, name, value).await?;
        info!("ACME: TXT {name} published in zone {}", zone.name);
        Ok(Made::Cloudflare {
            zone: zone.id.clone(),
            id,
        })
    }

    /// Wait until every server answers every record, or the propagation timeout passes.
    pub async fn wait_visible(&self) -> Result<(), String> {
        let deadline = Instant::now() + self.plan.propagation_timeout;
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
                    self.plan.propagation_timeout.as_secs(),
                    missing.join(", ")
                ));
            }
            tokio::time::sleep(POLL).await;
        }
    }

    /// Remove every record this order created; failures are logged, not returned, so they
    /// never hide the order's own outcome.
    pub async fn remove(self) {
        for (name, made) in &self.created {
            let done = match (made, &self.plan.provider) {
                (Made::Cloudflare { zone, id }, _) => {
                    self.cf
                        .as_ref()
                        .expect("a Cloudflare plan")
                        .remove(zone, id)
                        .await
                }
                (Made::Rfc2136 { zone, value }, Provider::Rfc2136 { server, key, .. }) => {
                    self.update(*server, key.as_ref(), zone, name, value, false)
                        .await
                }
                (Made::Exec { value }, Provider::Exec { command }) => {
                    run(command, "remove", name, value).await
                }
                _ => Ok(()),
            };
            if let Err(e) = done {
                warn!("ACME: could not remove TXT {name}: {e}");
            }
        }
    }
}

/// A Cloudflare zone's own name servers, which the CA's resolvers end up asking.
async fn zone_servers(zone: &Zone) -> Result<Vec<SocketAddr>, String> {
    if zone.name_servers.is_empty() {
        return Err(format!(
            "Cloudflare names no name servers for zone {}; set tls.acme.dns.nameservers",
            zone.name
        ));
    }
    let mut out = Vec::new();
    for ns in &zone.name_servers {
        let addrs: Vec<SocketAddr> = tokio::net::lookup_host((ns.as_str(), 53))
            .await
            .map_err(|e| format!("name server {ns}: {e}"))?
            .collect();
        // IPv4 where there is any: a host without an IPv6 route would wait in vain.
        let v4: Vec<SocketAddr> = addrs.iter().copied().filter(SocketAddr::is_ipv4).collect();
        let pick = if v4.is_empty() { addrs } else { v4 };
        if let Some(a) = pick.first() {
            out.push(*a);
        }
    }
    Ok(out)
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
            api_token_file: Some(token_file.to_string_lossy().into_owned()),
            api_url: Some(api.into()),
            server: None,
            zone: None,
            tsig_key: None,
            tsig_algorithm: None,
            tsig_secret_file: None,
            command: Vec::new(),
            nameservers: ns.iter().map(|s| s.to_string()).collect(),
            propagation_timeout: crate::units::Dur(Duration::from_secs(5)),
        }
    }

    fn cloudflare_plan(api: &str, token: &str, ns: Vec<SocketAddr>) -> DnsPlan {
        DnsPlan {
            provider: Provider::Cloudflare {
                api: api.into(),
                token: token.into(),
            },
            nameservers: ns,
            propagation_timeout: Duration::from_secs(5),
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
        let Provider::Cloudflare { api, token: t } = &p.provider else {
            panic!("{p:?}")
        };
        assert_eq!(
            (api.as_str(), t.as_str()),
            ("http://127.0.0.1:9/v4", "secret-token")
        );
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
        assert!(format!("{:?}", plan(&c).unwrap()).contains(CLOUDFLARE_API));
        c.provider = "route53".into();
        assert!(
            plan(&c)
                .unwrap_err()
                .contains("cloudflare, rfc2136 or exec")
        );
        let mut c = dns_cfg("https://x.test", &dir.join("missing"), &[]);
        assert!(plan(&c).unwrap_err().contains("missing"));
        c.api_token_file = Some(token.to_string_lossy().into_owned());
        c.nameservers = vec!["ns1.example.com".into()];
        assert!(plan(&c).unwrap_err().contains("not an address"));
        c.nameservers.clear();
        c.server = Some("192.0.2.1".into());
        assert!(
            plan(&c)
                .unwrap_err()
                .contains("server not used by provider cloudflare")
        );
        c.server = None;
        std::fs::write(&token, "two words").unwrap();
        assert!(plan(&c).unwrap_err().contains("one value"));

        // RFC 2136: a primary, a key and its secret in base64.
        let secret = dir.join("tsig");
        std::fs::write(&secret, "MDEyMzQ1Njc4OWFiY2RlZg==\n").unwrap();
        let mut r = dns_cfg("", &token, &[]);
        r.provider = "rfc2136".into();
        r.api_token_file = None;
        r.api_url = None;
        assert!(plan(&r).unwrap_err().contains("needs server"));
        r.server = Some("192.0.2.53".into());
        r.zone = Some("Example.COM.".into());
        r.tsig_key = Some("Conduit-Key.".into());
        assert!(plan(&r).unwrap_err().contains("go together"));
        r.tsig_secret_file = Some(secret.to_string_lossy().into_owned());
        r.tsig_algorithm = Some("hmac-sha512".into());
        let p = plan(&r).unwrap();
        let Provider::Rfc2136 {
            server,
            zone,
            key: Some(k),
        } = &p.provider
        else {
            panic!("{p:?}")
        };
        assert_eq!(*server, "192.0.2.53:53".parse().unwrap());
        assert_eq!(zone.as_deref(), Some("example.com"));
        assert_eq!(
            (k.name.as_str(), k.alg),
            ("conduit-key", rfc2136::Alg::Sha512)
        );
        assert_eq!(k.secret, b"0123456789abcdef");
        assert!(!format!("{p:?}").contains("0123"));
        r.tsig_algorithm = Some("hmac-md5".into());
        assert!(plan(&r).unwrap_err().contains("hmac-sha256"));
        r.tsig_algorithm = None;
        std::fs::write(&secret, "not base64!").unwrap();
        assert!(
            plan(&r).unwrap_err().contains("one value") || plan(&r).unwrap_err().contains("base64")
        );
        // Unsigned updates (a server that allows this address) are possible.
        r.tsig_key = None;
        r.tsig_secret_file = None;
        assert!(matches!(
            plan(&r).unwrap().provider,
            Provider::Rfc2136 { key: None, .. }
        ));

        // exec: a command, and servers to watch.
        let mut x = dns_cfg("", &token, &[]);
        x.provider = "exec".into();
        x.api_token_file = None;
        x.api_url = None;
        assert!(plan(&x).unwrap_err().contains("needs command"));
        x.command = vec!["/usr/local/bin/dns-hook".into()];
        assert!(plan(&x).unwrap_err().contains("needs nameservers"));
        x.nameservers = vec!["192.0.2.53".into()];
        assert!(matches!(plan(&x).unwrap().provider, Provider::Exec { .. }));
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
        let p = cloudflare_plan(&api, "secret-token", vec![ns]);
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
        let bad = cloudflare_plan(&api, "wrong", vec!["127.0.0.1:9".parse().unwrap()]);
        let e = Records::new(&bad)
            .add("a.example.com", "v")
            .await
            .unwrap_err();
        assert!(
            e.contains("HTTP 403") && e.contains("Invalid access token (9109)"),
            "{e}"
        );
        let p = cloudflare_plan(&api, "secret-token", vec!["127.0.0.1:9".parse().unwrap()]);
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
        let p = cloudflare_plan(&api, "secret-token", vec![ns]);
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

    #[tokio::test(flavor = "multi_thread")]
    async fn exec_runs_the_command() {
        let dir = std::env::temp_dir().join(format!("conduit-acme-exec-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let log = dir.join("calls");
        let script = dir.join("hook.sh");
        std::fs::write(
            &script,
            format!(
                "#!/bin/sh\necho \"$1 $2 $3 $4\" >> {}\n[ \"$3\" = _acme-challenge.fail.example.com ] && {{ echo 'zone not found' >&2; exit 3; }}\nexit 0\n",
                log.display()
            ),
        )
        .unwrap();
        std::os::unix::fs::PermissionsExt::set_mode(
            &mut std::fs::metadata(&script).unwrap().permissions(),
            0o755,
        );
        std::fs::set_permissions(&script, std::os::unix::fs::PermissionsExt::from_mode(0o755))
            .unwrap();
        let held = Arc::new(Mutex::new(Vec::<String>::new()));
        let h = held.clone();
        let ns = crate::dns::testserver::spawn(move |_| {
            crate::dns::testserver::Reply::Texts(h.lock().unwrap().clone())
        });
        let p = DnsPlan {
            provider: Provider::Exec {
                command: vec![script.to_string_lossy().into_owned(), "--zone-hint".into()],
            },
            nameservers: vec![ns],
            propagation_timeout: Duration::from_secs(5),
        };
        let mut r = Records::new(&p);
        r.add("*.example.com", "v1").await.unwrap();
        held.lock().unwrap().push("v1".into());
        r.wait_visible().await.unwrap();
        r.remove().await;
        let calls = std::fs::read_to_string(&log).unwrap();
        assert_eq!(
            calls,
            "--zone-hint add _acme-challenge.example.com v1\n--zone-hint remove _acme-challenge.example.com v1\n"
        );
        let e = Records::new(&p)
            .add("fail.example.com", "v")
            .await
            .unwrap_err();
        assert!(
            e.contains("exit status: 3") && e.contains("zone not found"),
            "{e}"
        );
        std::fs::remove_dir_all(&dir).ok();
    }
}
