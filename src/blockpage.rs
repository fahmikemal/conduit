//! The page a refused client sees: when a security plugin refuses a request (403) or a limit
//! holds it back (429, 503), the client gets a page that says so, with the URL, the time and
//! the request id to quote to the site's operator, instead of a bare status page. Clients
//! that ask for JSON get the same facts as JSON.
//!
//! The page names no product and no rule: a scanner learns nothing about what caught it; the
//! log line and the access log's `blocked_by` carry the details, found by the request id.
//! Everything that comes from the request is HTML-escaped, and the built-in page is served
//! with a Content-Security-Policy that allows no script at all.
//!
//! Refusals with other statuses (a `deny: 404` that hides a path, a `rate_limit` answering
//! 503 by choice is still a limit) and answers that carry their own body (`respond`,
//! authentication, a CrowdSec `ban_page`) are left as they are.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use bytes::Bytes;
use http::{HeaderName, HeaderValue, header};

use crate::config::{BlockPageConfig, BlockPageLanguage};

/// Largest template file accepted.
const MAX_TEMPLATE: u64 = 256 << 10;
/// Longest URL shown; longer ones are cut with an ellipsis.
const MAX_URL: usize = 300;
/// Longest `contact` accepted.
const MAX_CONTACT: usize = 200;

/// Why the client was refused, as the page explains it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reason {
    /// The request looked like an attack (`block_exploits`, AppSec, a `deny` rule).
    Security,
    /// The client's address is refused (`crowdsec`, `ip_filter`).
    Address,
    /// Too many requests (`rate_limit`, `concurrency`).
    Rate,
}

impl Reason {
    /// The page a refusal gets, from the access log's `blocked_by` and the status; `None`
    /// keeps the plain status page.
    pub fn of(blocked_by: &str, status: u16) -> Option<Reason> {
        let plugin = blocked_by.split(':').next().unwrap_or(blocked_by);
        match (plugin, status) {
            ("block_exploits" | "appsec" | "rules", 403) => Some(Reason::Security),
            ("crowdsec" | "ip_filter", 403) => Some(Reason::Address),
            ("rate_limit" | "concurrency", 429 | 503) => Some(Reason::Rate),
            _ => None,
        }
    }

    fn index(self) -> usize {
        self as usize
    }

    fn word(self) -> &'static str {
        ["security", "address", "rate"][self.index()]
    }

    fn error(self) -> &'static str {
        ["request_blocked", "access_blocked", "too_many_requests"][self.index()]
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Lang {
    En,
    Id,
}

struct Words {
    code: &'static str,
    title: [&'static str; 3],
    message: [&'static str; 3],
    /// `{contact}` is replaced.
    help_contact: &'static str,
    help: &'static str,
    url: &'static str,
    time: &'static str,
    request_id: &'static str,
    you: &'static str,
    gateway: &'static str,
    site: &'static str,
    refused: &'static str,
    held: &'static str,
    passed: &'static str,
}

const EN: Words = Words {
    code: "en",
    title: ["Request blocked", "Access blocked", "Too many requests"],
    message: [
        "This request was blocked because it looked like a threat to the security of this site.",
        "Requests from your network address are blocked by the security rules of this site.",
        "You sent too many requests in a short time. Wait a moment, then try again.",
    ],
    help_contact: "If you believe this is a mistake, contact {contact} and include the request ID.",
    help: "If you believe this is a mistake, contact the administrator of this site and include the request ID.",
    url: "URL",
    time: "Time",
    request_id: "Request ID",
    you: "You",
    gateway: "Security gateway",
    site: "Website",
    refused: "Refused",
    held: "Held back",
    passed: "Not reached",
};

const ID: Words = Words {
    code: "id",
    title: [
        "Permintaan diblokir",
        "Akses diblokir",
        "Terlalu banyak permintaan",
    ],
    message: [
        "Permintaan ini diblokir karena terdeteksi berpotensi membahayakan keamanan situs ini.",
        "Permintaan dari alamat jaringan Anda diblokir oleh aturan keamanan situs ini.",
        "Anda mengirim terlalu banyak permintaan dalam waktu singkat. Tunggu sebentar, lalu coba lagi.",
    ],
    help_contact: "Jika menurut Anda ini keliru, hubungi {contact} dan sertakan ID permintaan.",
    help: "Jika menurut Anda ini keliru, hubungi pengelola situs ini dan sertakan ID permintaan.",
    url: "URL",
    time: "Waktu",
    request_id: "ID permintaan",
    you: "Anda",
    gateway: "Gerbang keamanan",
    site: "Situs",
    refused: "Ditolak",
    held: "Ditahan",
    passed: "Tidak diteruskan",
};

impl Lang {
    fn words(self) -> &'static Words {
        match self {
            Lang::En => &EN,
            Lang::Id => &ID,
        }
    }
}

/// The language a client asks for: the supported one with the highest `q` in
/// `Accept-Language` (the first on a tie), English when it names neither.
fn pick_language(accept_language: Option<&[u8]>) -> Lang {
    let Some(v) = accept_language.and_then(|v| std::str::from_utf8(v).ok()) else {
        return Lang::En;
    };
    let mut best: Option<(f32, Lang)> = None;
    for item in v.split(',') {
        let mut parts = item.split(';');
        let tag = parts.next().unwrap_or("").trim();
        let primary = tag.split('-').next().unwrap_or("").to_ascii_lowercase();
        let lang = match primary.as_str() {
            "en" => Lang::En,
            // `in` is the code Indonesian had before 1989; old Java clients still send it.
            "id" | "in" => Lang::Id,
            _ => continue,
        };
        let mut q = 1.0f32;
        for p in parts {
            if let Some(x) = p.trim().strip_prefix("q=") {
                q = x.trim().parse().unwrap_or(0.0);
            }
        }
        if q > 0.0 && best.is_none_or(|(b, _)| q > b) {
            best = Some((q, lang));
        }
    }
    best.map_or(Lang::En, |(_, l)| l)
}

/// Whether the client wants JSON: its `Accept` names a JSON type and not HTML.
fn wants_json(accept: Option<&[u8]>) -> bool {
    let Some(a) = accept.and_then(|v| std::str::from_utf8(v).ok()) else {
        return false;
    };
    let a = a.to_ascii_lowercase();
    a.contains("json") && !a.contains("text/html")
}

/// `contact`, as the page shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Contact {
    Email(String),
    Link(String),
    Text(String),
}

impl Contact {
    fn parse(s: &str) -> Result<Contact, String> {
        let s = s.trim();
        if s.is_empty() {
            return Err("block_page.contact is empty".into());
        }
        if s.chars().count() > MAX_CONTACT {
            return Err(format!(
                "block_page.contact is longer than {MAX_CONTACT} characters"
            ));
        }
        if s.chars().any(char::is_control) {
            return Err("block_page.contact has a control character".into());
        }
        let lower = s.to_ascii_lowercase();
        Ok(
            if lower.starts_with("https://") || lower.starts_with("http://") {
                if s.contains(char::is_whitespace) {
                    return Err("block_page.contact: a URL cannot contain spaces".into());
                }
                Contact::Link(s.into())
            } else if let Some(addr) = lower.strip_prefix("mailto:").map(|_| &s[7..]) {
                Contact::Email(addr.into())
            } else if !s.contains(char::is_whitespace)
                && s.split_once('@')
                    .is_some_and(|(u, d)| !u.is_empty() && d.contains('.') && !d.contains('@'))
            {
                Contact::Email(s.into())
            } else {
                Contact::Text(s.into())
            },
        )
    }

    fn text(&self) -> &str {
        match self {
            Contact::Email(s) | Contact::Link(s) | Contact::Text(s) => s,
        }
    }

    fn html(&self) -> String {
        match self {
            Contact::Email(s) => format!("<a href=\"mailto:{}\">{}</a>", escape(s), escape(s)),
            Contact::Link(s) => format!(
                "<a href=\"{}\" rel=\"noopener noreferrer\">{}</a>",
                escape(s),
                escape(s)
            ),
            Contact::Text(s) => escape(s),
        }
    }
}

/// A `{{name}}` of a template.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Var {
    Status,
    Title,
    Message,
    Help,
    Url,
    Time,
    RequestId,
    Contact,
    Lang,
    Reason,
}

const VARS: [(&str, Var); 10] = [
    ("status", Var::Status),
    ("title", Var::Title),
    ("message", Var::Message),
    ("help", Var::Help),
    ("url", Var::Url),
    ("time", Var::Time),
    ("request_id", Var::RequestId),
    ("contact", Var::Contact),
    ("lang", Var::Lang),
    ("reason", Var::Reason),
];

#[derive(Debug, Clone, PartialEq, Eq)]
enum Seg {
    Text(String),
    Var(Var),
}

/// An operator's page: literal HTML and `{{placeholders}}`, each filled HTML-escaped.
#[derive(Debug, PartialEq, Eq)]
pub struct Template(Vec<Seg>);

impl Template {
    fn parse(text: &str) -> Result<Template, String> {
        let mut segs = Vec::new();
        let mut rest = text;
        while let Some(open) = rest.find("{{") {
            let Some(len) = rest[open + 2..].find("}}") else {
                return Err("a {{ without }}".into());
            };
            let name = rest[open + 2..open + 2 + len].trim();
            let var = VARS
                .iter()
                .find(|(n, _)| *n == name)
                .map(|(_, v)| *v)
                .ok_or_else(|| {
                    format!(
                        "unknown placeholder {{{{{name}}}}}; known: {}",
                        VARS.iter().map(|(n, _)| *n).collect::<Vec<_>>().join(", ")
                    )
                })?;
            if open > 0 {
                segs.push(Seg::Text(rest[..open].into()));
            }
            segs.push(Seg::Var(var));
            rest = &rest[open + 2 + len + 2..];
        }
        if !rest.is_empty() {
            segs.push(Seg::Text(rest.into()));
        }
        Ok(Template(segs))
    }

    fn load(path: &str) -> Result<Template, String> {
        let size = std::fs::metadata(path)
            .map_err(|e| format!("block_page.template {path}: {e}"))?
            .len();
        if size > MAX_TEMPLATE {
            return Err(format!(
                "block_page.template {path}: {size} bytes, more than {MAX_TEMPLATE}"
            ));
        }
        let text = std::fs::read_to_string(path)
            .map_err(|e| format!("block_page.template {path}: {e}"))?;
        Template::parse(&text).map_err(|e| format!("block_page.template {path}: {e}"))
    }
}

/// A site's (or the defaults') compiled `block_page`.
#[derive(Debug)]
pub struct BlockPage {
    enabled: bool,
    contact: Option<Contact>,
    template: Option<Arc<Template>>,
    language: BlockPageLanguage,
}

/// Templates read during one build, by path, so sites sharing one read it once.
pub type Templates = HashMap<String, Arc<Template>>;

/// What the page shows of the request.
pub struct Request<'a> {
    pub status: u16,
    pub https: bool,
    pub host: &'a str,
    /// The path, without the query.
    pub path: &'a str,
    pub accept: Option<&'a [u8]>,
    pub accept_language: Option<&'a [u8]>,
    pub request_id: &'a str,
    pub time: SystemTime,
}

/// The body and the headers that go with it.
pub struct Rendered {
    pub body: Bytes,
    pub headers: Vec<(HeaderName, HeaderValue)>,
}

const CSP: &str = "default-src 'none'; style-src 'unsafe-inline'; img-src data:; \
                   base-uri 'none'; form-action 'none'; frame-ancestors 'none'";

impl BlockPage {
    pub fn build(
        cfg: &BlockPageConfig,
        templates: &mut Templates,
        watched: &mut Vec<PathBuf>,
    ) -> Result<BlockPage, String> {
        let contact = cfg.contact.as_deref().map(Contact::parse).transpose()?;
        let template = match &cfg.template {
            Some(p) => Some(match templates.get(p) {
                Some(t) => t.clone(),
                None => {
                    let t = Arc::new(Template::load(p)?);
                    templates.insert(p.clone(), t.clone());
                    let path = PathBuf::from(p);
                    if !watched.contains(&path) {
                        watched.push(path);
                    }
                    t
                }
            }),
            None => None,
        };
        Ok(BlockPage {
            enabled: cfg.enabled.unwrap_or(true),
            contact,
            template,
            language: cfg.language.unwrap_or_default(),
        })
    }

    pub fn enabled(&self) -> bool {
        self.enabled
    }

    pub fn render(&self, reason: Reason, req: &Request<'_>) -> Rendered {
        let lang = match self.language {
            BlockPageLanguage::Auto => pick_language(req.accept_language),
            BlockPageLanguage::En => Lang::En,
            BlockPageLanguage::Id => Lang::Id,
        };
        let w = lang.words();
        let secs = req
            .time
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        let stamp = crate::timefmt::rfc3339(secs);
        let mut headers = vec![
            (header::CACHE_CONTROL, HeaderValue::from_static("no-store")),
            (
                header::X_CONTENT_TYPE_OPTIONS,
                HeaderValue::from_static("nosniff"),
            ),
            (
                header::VARY,
                HeaderValue::from_static("Accept, Accept-Language"),
            ),
            (header::CONTENT_LANGUAGE, HeaderValue::from_static(w.code)),
        ];
        if wants_json(req.accept) {
            let mut v = serde_json::json!({
                "status": req.status,
                "error": reason.error(),
                "message": w.message[reason.index()],
                "request_id": req.request_id,
                "time": stamp,
            });
            if let Some(c) = &self.contact {
                v["contact"] = c.text().into();
            }
            headers.push((
                header::CONTENT_TYPE,
                HeaderValue::from_static("application/json"),
            ));
            let mut body = serde_json::to_vec(&v).unwrap_or_default();
            body.push(b'\n');
            return Rendered {
                body: Bytes::from(body),
                headers,
            };
        }
        let url = shown_url(req);
        let time = format!("{} UTC", stamp.replace('T', " ").trim_end_matches('Z'));
        let help = match &self.contact {
            Some(c) => {
                let (a, b) = w
                    .help_contact
                    .split_once("{contact}")
                    .unwrap_or((w.help, ""));
                format!("{}{}{}", escape(a), c.html(), escape(b))
            }
            None => escape(w.help),
        };
        headers.push((
            header::CONTENT_TYPE,
            HeaderValue::from_static("text/html; charset=utf-8"),
        ));
        let body = match &self.template {
            Some(t) => {
                let mut out = String::new();
                for seg in &t.0 {
                    match seg {
                        Seg::Text(s) => out.push_str(s),
                        Seg::Var(v) => out.push_str(&match v {
                            Var::Status => req.status.to_string(),
                            Var::Title => escape(w.title[reason.index()]),
                            Var::Message => escape(w.message[reason.index()]),
                            Var::Help => help.clone(),
                            Var::Url => escape(&url),
                            Var::Time => escape(&time),
                            Var::RequestId => escape(req.request_id),
                            Var::Contact => {
                                self.contact.as_ref().map_or(String::new(), |c| c.html())
                            }
                            Var::Lang => w.code.into(),
                            Var::Reason => reason.word().into(),
                        }),
                    }
                }
                out
            }
            None => {
                headers.push((
                    header::CONTENT_SECURITY_POLICY,
                    HeaderValue::from_static(CSP),
                ));
                builtin(w, reason, req.status, &url, &time, req.request_id, &help)
            }
        };
        Rendered {
            body: Bytes::from(body),
            headers,
        }
    }
}

/// `https://host/path`, cut to `MAX_URL` characters.
fn shown_url(req: &Request<'_>) -> String {
    let mut url = format!(
        "{}://{}{}",
        if req.https { "https" } else { "http" },
        req.host,
        req.path
    );
    if let Some((i, _)) = url.char_indices().nth(MAX_URL) {
        url.truncate(i);
        url.push('…');
    }
    url
}

/// Text made safe inside HTML elements and quoted attributes.
pub fn escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            c => out.push(c),
        }
    }
    out
}

const STYLE: &str = r#"
:root{--bg:#f6f5f2;--card:#fffdfa;--line:#e4e0d8;--ink:#1d1b18;--muted:#6b665e;--soft:#efece6;
--bad:#c2410c;--bad-soft:#fdeee5;--warn:#a16207;--warn-soft:#fbf3dc;--ok:#15803d;--ok-soft:#e7f4ea;color-scheme:light}
@media (prefers-color-scheme:dark){:root{--bg:#161513;--card:#1e1d1a;--line:#34322d;--ink:#f1eee8;
--muted:#a39d93;--soft:#28261f;--bad:#fb923c;--bad-soft:#3a2216;--warn:#facc15;--warn-soft:#352c10;
--ok:#4ade80;--ok-soft:#173222;color-scheme:dark}}
*{box-sizing:border-box}
body{margin:0;min-height:100vh;background:var(--bg);color:var(--ink);
font:16px/1.55 system-ui,-apple-system,"Segoe UI",Roboto,"Noto Sans",Ubuntu,sans-serif;
display:flex;align-items:center;justify-content:center;padding:24px 16px}
main{width:100%;max-width:680px;background:var(--card);border:1px solid var(--line);border-radius:16px;overflow:hidden}
.top{padding:32px 32px 24px;display:flex;gap:20px;align-items:flex-start}
.badge{flex:none;width:56px;height:56px;border-radius:14px;display:grid;place-items:center;background:var(--tone-soft);color:var(--tone)}
.badge svg{width:30px;height:30px}
.code{font-size:13px;font-weight:600;letter-spacing:.08em;color:var(--tone);margin:2px 0 4px}
h1{font-size:24px;line-height:1.25;margin:0 0 8px;font-weight:650}
p{margin:0;color:var(--muted)}
dl{margin:0;padding:0 32px 24px;display:grid;grid-template-columns:max-content 1fr;gap:10px 20px}
dt{color:var(--muted);font-size:14px}
dd{margin:0;font-size:14px;min-width:0;overflow-wrap:anywhere}
.mono{font-family:ui-monospace,SFMono-Regular,Menlo,Consolas,"Liberation Mono",monospace}
.rid{user-select:all;background:var(--soft);border-radius:6px;padding:1px 6px}
.help{padding:0 32px 28px;font-size:14px}
.help a{color:inherit}
.path{border-top:1px solid var(--line);background:var(--soft);padding:28px 24px 24px;display:flex;align-items:flex-start;justify-content:center}
.node{display:flex;flex-direction:column;align-items:center;gap:8px;width:120px;text-align:center;font-size:13px;color:var(--muted)}
.icon{position:relative;width:56px;height:56px;border-radius:50%;background:var(--card);border:1px solid var(--line);display:grid;place-items:center;color:var(--ink)}
.icon svg{width:28px;height:28px}
.mark{position:absolute;right:-4px;bottom:-4px;width:22px;height:22px;border-radius:50%;display:grid;place-items:center;border:2px solid var(--soft)}
.mark svg{width:12px;height:12px}
.mark.ok{background:var(--ok);color:var(--card)}
.mark.idle{background:var(--line);color:var(--muted)}
.link{flex:1;max-width:120px;margin-top:27px;height:2px;background:var(--line);position:relative}
.link.cut{background:repeating-linear-gradient(90deg,var(--tone) 0 6px,transparent 6px 10px)}
.link .x{position:absolute;left:50%;top:50%;transform:translate(-50%,-50%);width:24px;height:24px;border-radius:50%;background:var(--tone);color:var(--card);display:grid;place-items:center;border:2px solid var(--soft)}
.link .x svg{width:12px;height:12px}
.link .label{position:absolute;left:50%;top:18px;transform:translateX(-50%);white-space:nowrap;font-size:12px;color:var(--tone)}
.security,.address{--tone:var(--bad);--tone-soft:var(--bad-soft)}
.rate{--tone:var(--warn);--tone-soft:var(--warn-soft)}
@media (max-width:520px){.top{padding:24px 20px 20px;gap:14px}.badge{width:44px;height:44px}.badge svg{width:24px;height:24px}
h1{font-size:20px}dl{padding:0 20px 20px;grid-template-columns:1fr;gap:2px}dd{margin-bottom:8px}
.help{padding:0 20px 24px}.path{padding:22px 8px 18px}.node{width:72px;font-size:12px}.link{min-width:44px}
.icon{width:46px;height:46px}.icon svg{width:22px;height:22px}.link{margin-top:22px}.link .label{font-size:11px}}
"#;

const SVG_SHIELD: &str = r#"<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M12 3l7 3v5c0 4.5-3 8.3-7 10-4-1.7-7-5.5-7-10V6l7-3z"/></svg>"#;
const SVG_ALERT: &str = r#"<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M12 3l7 3v5c0 4.5-3 8.3-7 10-4-1.7-7-5.5-7-10V6l7-3z"/><path d="M12 8v4.5"/><path d="M12 16h.01"/></svg>"#;
const SVG_CLOCK: &str = r#"<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><circle cx="12" cy="12" r="8.5"/><path d="M12 7.5V12l3 2"/></svg>"#;
const SVG_PERSON: &str = r#"<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><circle cx="12" cy="8" r="3.5"/><path d="M5 20c.8-3.6 3.6-5.5 7-5.5s6.2 1.9 7 5.5"/></svg>"#;
const SVG_SERVER: &str = r#"<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><rect x="4" y="4" width="16" height="7" rx="1.5"/><rect x="4" y="13" width="16" height="7" rx="1.5"/><path d="M8 7.5h.01M8 16.5h.01"/></svg>"#;
const SVG_CHECK: &str = r#"<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="3.2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M5 12.5l4.5 4.5L19 7.5"/></svg>"#;
const SVG_CROSS: &str = r#"<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="3.2" stroke-linecap="round" aria-hidden="true"><path d="M6 6l12 12M18 6L6 18"/></svg>"#;
const SVG_PAUSE: &str = r#"<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="3.2" stroke-linecap="round" aria-hidden="true"><path d="M9 6v12M15 6v12"/></svg>"#;
const SVG_DASH: &str = r#"<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="3.2" stroke-linecap="round" aria-hidden="true"><path d="M7 12h10"/></svg>"#;

fn builtin(
    w: &Words,
    reason: Reason,
    status: u16,
    url: &str,
    time: &str,
    request_id: &str,
    help: &str,
) -> String {
    let i = reason.index();
    let (badge, mark, cut) = match reason {
        Reason::Rate => (SVG_CLOCK, SVG_PAUSE, w.held),
        _ => (SVG_ALERT, SVG_CROSS, w.refused),
    };
    format!(
        "<!DOCTYPE html>\n<html lang=\"{lang}\">\n<head>\n<meta charset=\"utf-8\">\n\
         <meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\n\
         <meta name=\"robots\" content=\"noindex\">\n<title>{status} · {title}</title>\n\
         <style>{STYLE}</style>\n</head>\n<body>\n<main class=\"{word}\">\n\
         <div class=\"top\"><div class=\"badge\">{badge}</div><div>\
         <div class=\"code\">{status}</div><h1>{title}</h1><p>{message}</p></div></div>\n\
         <dl>\n<dt>{l_url}</dt><dd class=\"mono\">{url}</dd>\n\
         <dt>{l_time}</dt><dd>{time}</dd>\n\
         <dt>{l_rid}</dt><dd><span class=\"mono rid\">{rid}</span></dd>\n</dl>\n\
         <p class=\"help\">{help}</p>\n\
         <div class=\"path\" role=\"img\" aria-label=\"{you} → {gateway}: {cut}\">\n\
         <div class=\"node\"><div class=\"icon\">{SVG_PERSON}</div>{you}</div>\n\
         <div class=\"link cut\"><span class=\"x\">{mark}</span><span class=\"label\">{cut}</span></div>\n\
         <div class=\"node\"><div class=\"icon\">{SVG_SHIELD}<span class=\"mark ok\">{SVG_CHECK}</span></div>{gateway}</div>\n\
         <div class=\"link\"></div>\n\
         <div class=\"node\"><div class=\"icon\">{SVG_SERVER}<span class=\"mark idle\">{SVG_DASH}</span></div>{site}<br>\
         <small>{passed}</small></div>\n\
         </div>\n</main>\n</body>\n</html>\n",
        lang = w.code,
        title = escape(w.title[i]),
        message = escape(w.message[i]),
        word = reason.word(),
        l_url = escape(w.url),
        url = escape(url),
        l_time = escape(w.time),
        time = escape(time),
        l_rid = escape(w.request_id),
        rid = escape(request_id),
        you = escape(w.you),
        gateway = escape(w.gateway),
        site = escape(w.site),
        cut = escape(cut),
        passed = escape(w.passed),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn page(cfg: &str) -> BlockPage {
        let cfg: BlockPageConfig = serde_saphyr::from_str(cfg).unwrap();
        BlockPage::build(&cfg, &mut Templates::new(), &mut Vec::new()).unwrap()
    }

    fn request<'a>(path: &'a str, accept: Option<&'a str>, lang: Option<&'a str>) -> Request<'a> {
        Request {
            status: 403,
            https: true,
            host: "shop.example.com",
            path,
            accept: accept.map(str::as_bytes),
            accept_language: lang.map(str::as_bytes),
            request_id: "0a1b2c3d0000000000000007",
            time: UNIX_EPOCH + std::time::Duration::from_secs(1_794_667_562),
        }
    }

    fn text(r: &Rendered) -> &str {
        std::str::from_utf8(&r.body).unwrap()
    }

    fn header<'a>(r: &'a Rendered, name: &HeaderName) -> Option<&'a str> {
        r.headers
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, v)| v.to_str().unwrap())
    }

    #[test]
    fn reasons() {
        for (by, status, want) in [
            ("block_exploits:sqli", 403, Some(Reason::Security)),
            ("block_exploits:dotfiles", 403, Some(Reason::Security)),
            ("appsec", 403, Some(Reason::Security)),
            ("rules", 403, Some(Reason::Security)),
            ("crowdsec", 403, Some(Reason::Address)),
            ("ip_filter", 403, Some(Reason::Address)),
            ("rate_limit", 429, Some(Reason::Rate)),
            ("concurrency", 503, Some(Reason::Rate)),
            // A status chosen to hide something keeps the plain page.
            ("rules", 404, None),
            ("ip_filter", 404, None),
            ("block_exploits:xss", 400, None),
            ("rate_limit", 403, None),
            // Authentication answers with its own challenge.
            ("basic_auth", 401, None),
            ("forward_auth", 403, None),
            ("mtls", 403, None),
        ] {
            assert_eq!(Reason::of(by, status), want, "{by} {status}");
        }
    }

    #[test]
    fn languages() {
        for (header, want) in [
            (None, Lang::En),
            (Some("id-ID,id;q=0.9,en-US;q=0.8,en;q=0.7"), Lang::Id),
            (Some("en-US,en;q=0.9,id;q=0.8"), Lang::En),
            (Some("de-DE,id;q=0.5,en;q=0.4"), Lang::Id),
            (Some("de-DE,fr;q=0.8"), Lang::En),
            (Some("en;q=0.2, ID;q=0.9"), Lang::Id),
            (Some("id;q=0, en;q=0.1"), Lang::En),
            (Some("in-ID"), Lang::Id),
            (Some("en, id"), Lang::En),
            (Some("*"), Lang::En),
            (Some("id;q=abc"), Lang::En),
        ] {
            assert_eq!(pick_language(header.map(str::as_bytes)), want, "{header:?}");
        }
    }

    #[test]
    fn json_is_for_clients_that_ask() {
        assert!(wants_json(Some(b"application/json")));
        assert!(wants_json(Some(b"application/problem+json, */*;q=0.1")));
        assert!(!wants_json(Some(
            b"text/html,application/xhtml+xml,application/json;q=0.9"
        )));
        assert!(!wants_json(Some(b"*/*")));
        assert!(!wants_json(None));
    }

    #[test]
    fn the_page_shows_the_request_and_escapes_it() {
        let p = page("{}");
        let r = p.render(
            Reason::Security,
            &request("/search/<script>alert(1)</script>\"'&", None, Some("id")),
        );
        let html = text(&r);
        assert!(html.starts_with("<!DOCTYPE html>"), "{html}");
        assert!(html.contains("<html lang=\"id\">"));
        assert!(html.contains("Permintaan diblokir"));
        assert!(html.contains(
            "https://shop.example.com/search/&lt;script&gt;alert(1)&lt;/script&gt;&quot;&#39;&amp;"
        ));
        assert!(!html.contains("<script"), "{html}");
        assert!(html.contains("2026-11-14 14:46:02 UTC"));
        assert!(html.contains("0a1b2c3d0000000000000007"));
        assert!(html.contains("hubungi pengelola situs ini"));
        // No product name, no rule.
        assert!(!html.to_ascii_lowercase().contains("conduit"));
        assert_eq!(
            header(&r, &header::CONTENT_TYPE),
            Some("text/html; charset=utf-8")
        );
        assert_eq!(header(&r, &header::CACHE_CONTROL), Some("no-store"));
        assert_eq!(header(&r, &header::CONTENT_LANGUAGE), Some("id"));
        assert!(
            header(&r, &header::CONTENT_SECURITY_POLICY)
                .unwrap()
                .starts_with("default-src 'none'")
        );
        let en = p.render(Reason::Rate, &request("/", None, Some("en-GB")));
        assert!(text(&en).contains("Too many requests"));
        assert!(text(&en).contains("class=\"rate\""));
        let addr = p.render(Reason::Address, &request("/", None, None));
        assert!(text(&addr).contains("network address"));
    }

    #[test]
    fn long_urls_are_cut() {
        let long = format!("/{}", "é".repeat(1000));
        let url = shown_url(&request(&long, None, None));
        assert_eq!(url.chars().count(), MAX_URL + 1);
        assert!(url.ends_with('…'));
    }

    #[test]
    fn json_answer() {
        let p = page("{ contact: support@example.com, language: en }");
        let r = p.render(
            Reason::Security,
            &request("/x", Some("application/json"), Some("id")),
        );
        let v: serde_json::Value = serde_json::from_slice(&r.body).unwrap();
        assert_eq!(v["status"], 403);
        assert_eq!(v["error"], "request_blocked");
        assert_eq!(v["request_id"], "0a1b2c3d0000000000000007");
        assert_eq!(v["time"], "2026-11-14T14:46:02Z");
        assert_eq!(v["contact"], "support@example.com");
        // `language: en` wins over the client's Indonesian.
        assert!(v["message"].as_str().unwrap().starts_with("This request"));
        assert_eq!(header(&r, &header::CONTENT_TYPE), Some("application/json"));
        assert_eq!(header(&r, &header::CONTENT_SECURITY_POLICY), None);
    }

    #[test]
    fn contacts() {
        assert_eq!(
            Contact::parse("support@example.com"),
            Ok(Contact::Email("support@example.com".into()))
        );
        assert_eq!(
            Contact::parse("mailto:a@b.co"),
            Ok(Contact::Email("a@b.co".into()))
        );
        assert_eq!(
            Contact::parse("https://example.com/help"),
            Ok(Contact::Link("https://example.com/help".into()))
        );
        assert_eq!(
            Contact::parse("WhatsApp 0812 3456"),
            Ok(Contact::Text("WhatsApp 0812 3456".into()))
        );
        // A javascript: URL is plain text, never a link.
        assert_eq!(
            Contact::parse("javascript:alert(1)"),
            Ok(Contact::Text("javascript:alert(1)".into()))
        );
        assert!(Contact::parse("").is_err());
        assert!(Contact::parse("a\nb").is_err());
        assert!(Contact::parse(&"x".repeat(MAX_CONTACT + 1)).is_err());
        let p = page("{ contact: \"<b>ops</b>@example.com\" }");
        let html = text(&p.render(Reason::Security, &request("/", None, None))).to_owned();
        assert!(!html.contains("<b>"), "{html}");
        let p = page("{ contact: \"https://example.com/?a=1&b=\\\"x\" }");
        let html = text(&p.render(Reason::Security, &request("/", None, None))).to_owned();
        assert!(
            html.contains("href=\"https://example.com/?a=1&amp;b=&quot;x\""),
            "{html}"
        );
    }

    #[test]
    fn templates() {
        let t = Template::parse(
            "<h1>{{ status }} {{title}}</h1>{{url}}|{{request_id}}|{{reason}}|{{lang}}|{{contact}}",
        )
        .unwrap();
        let p = BlockPage {
            enabled: true,
            contact: Some(Contact::Email("ops@example.com".into())),
            template: Some(Arc::new(t)),
            language: BlockPageLanguage::Auto,
        };
        let r = p.render(Reason::Rate, &request("/a<b", None, None));
        assert_eq!(
            text(&r),
            "<h1>403 Too many requests</h1>https://shop.example.com/a&lt;b|0a1b2c3d0000000000000007|rate|en|\
             <a href=\"mailto:ops@example.com\">ops@example.com</a>"
        );
        // An operator's page may load its own assets: no CSP is added.
        assert_eq!(header(&r, &header::CONTENT_SECURITY_POLICY), None);
        assert!(
            Template::parse("{{nope}}")
                .unwrap_err()
                .contains("unknown placeholder {{nope}}")
        );
        assert!(Template::parse("a {{status").is_err());
        assert_eq!(
            Template::parse("plain").unwrap().0,
            vec![Seg::Text("plain".into())]
        );
    }

    #[test]
    fn template_files_are_read_once_and_watched() {
        let dir = std::env::temp_dir().join(format!("conduit-blockpage-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("blocked.html");
        std::fs::write(&path, "<p>{{message}}</p>").unwrap();
        let p = path.to_str().unwrap().to_owned();
        let cfg = BlockPageConfig {
            template: Some(p.clone()),
            ..BlockPageConfig::default()
        };
        let (mut templates, mut watched) = (Templates::new(), Vec::new());
        let a = BlockPage::build(&cfg, &mut templates, &mut watched).unwrap();
        let b = BlockPage::build(&cfg, &mut templates, &mut watched).unwrap();
        assert!(Arc::ptr_eq(
            a.template.as_ref().unwrap(),
            b.template.as_ref().unwrap()
        ));
        assert_eq!(watched, vec![path.clone()]);
        std::fs::write(&path, "x".repeat(MAX_TEMPLATE as usize + 1)).unwrap();
        let e = BlockPage::build(&cfg, &mut Templates::new(), &mut Vec::new()).unwrap_err();
        assert!(e.contains("more than"), "{e}");
        std::fs::write(&path, "{{oops}}").unwrap();
        let e = BlockPage::build(&cfg, &mut Templates::new(), &mut Vec::new()).unwrap_err();
        assert!(e.contains("unknown placeholder"), "{e}");
        let missing = BlockPageConfig {
            template: Some("/nonexistent/blocked.html".into()),
            ..BlockPageConfig::default()
        };
        assert!(BlockPage::build(&missing, &mut Templates::new(), &mut Vec::new()).is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn configuration() {
        assert!(page("{}").enabled());
        assert!(!page("off").enabled());
        assert!(!page("false").enabled());
        assert!(page("true").enabled());
        assert!(!page("{ enabled: false }").enabled());
        assert!(serde_saphyr::from_str::<BlockPageConfig>("nope").is_err());
        assert!(serde_saphyr::from_str::<BlockPageConfig>("{ colour: red }").is_err());
        assert!(serde_saphyr::from_str::<BlockPageConfig>("{ language: fr }").is_err());
        let site: BlockPageConfig = serde_saphyr::from_str("{ contact: a@b.co }").unwrap();
        let defaults: BlockPageConfig =
            serde_saphyr::from_str("{ contact: x@y.co, language: id, enabled: false }").unwrap();
        let merged = site.over(&defaults);
        assert_eq!(merged.contact.as_deref(), Some("a@b.co"));
        assert_eq!(merged.language, Some(BlockPageLanguage::Id));
        assert_eq!(merged.enabled, Some(false));
    }
}
