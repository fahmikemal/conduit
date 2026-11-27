//! The page a refused client sees: when a security plugin refuses a request (403) or a limit
//! holds it back (429, 503), the client gets a page that says so, with the URL, the time and
//! the request id to quote to the site's operator, instead of a bare status page. A limit's
//! page offers to try again and says when, from its `Retry-After`. Clients that ask for JSON
//! get the same facts as JSON.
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

/// `Cache-Control` of pages conduit writes itself: not stored, not rewritten on the way.
pub const NO_STORE: &str = "no-store, no-transform";

/// Largest template file accepted.
const MAX_TEMPLATE: u64 = 256 << 10;
/// Longest URL shown; longer ones are cut with an ellipsis.
const MAX_URL: usize = 300;
/// Longest `contact` accepted.
const MAX_CONTACT: usize = 200;

/// Why the client was refused, as the page explains it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reason {
    /// The request looked like an attack (`block_exploits`, AppSec, a `deny` rule) or came
    /// from a refused bot (`bots`).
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
            ("block_exploits" | "appsec" | "rules" | "bots", 403) => Some(Reason::Security),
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
    site: &'static str,
    /// Where the request stopped, for a refusal and for a limit.
    refused: &'static str,
    held: &'static str,
    /// Under the site: the request never got there.
    passed: &'static str,
    /// The button of a limit's page.
    retry: &'static str,
    /// `{wait}` is replaced with `seconds` or `minutes`.
    retry_in: &'static str,
    /// `{n}` is replaced; `[one, many]`.
    seconds: [&'static str; 2],
    minutes: [&'static str; 2],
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
    site: "Website",
    refused: "Blocked here",
    held: "Paused here",
    passed: "Not contacted",
    retry: "Try again",
    retry_in: "You can try again in {wait}.",
    seconds: ["1 second", "{n} seconds"],
    minutes: ["1 minute", "{n} minutes"],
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
    site: "Situs",
    refused: "Diblokir di sini",
    held: "Ditahan di sini",
    passed: "Tidak dihubungi",
    retry: "Coba lagi",
    retry_in: "Anda bisa mencoba lagi dalam {wait}.",
    seconds: ["1 detik", "{n} detik"],
    minutes: ["1 menit", "{n} menit"],
};

impl Lang {
    fn words(self) -> &'static Words {
        match self {
            Lang::En => &EN,
            Lang::Id => &ID,
        }
    }
}

impl Words {
    /// `Retry-After` in words: seconds under two minutes, whole minutes (rounded up) above.
    fn wait(&self, secs: u64) -> String {
        let (forms, n) = if secs < 120 {
            (self.seconds, secs.max(1))
        } else {
            (self.minutes, secs.div_ceil(60))
        };
        let amount = if n == 1 {
            forms[0].to_owned()
        } else {
            forms[1].replace("{n}", &n.to_string())
        };
        self.retry_in.replace("{wait}", &amount)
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
    /// The limit's `Retry-After`, in seconds, when it sent one.
    pub retry_after: Option<u64>,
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
            // no-transform: a CDN must not rewrite the page (Cloudflare's Email Obfuscation
            // would hide the contact behind a script this page's CSP does not run).
            (header::CACHE_CONTROL, HeaderValue::from_static(NO_STORE)),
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
            if let (Reason::Rate, Some(secs)) = (reason, req.retry_after) {
                v["retry_after"] = secs.into();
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
                builtin(w, reason, req, &url, &time, &help)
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
:root{--bg:#fafaf9;--ink:#1c1b19;--muted:#6b6862;--faint:#d9d6d0;--line:#e7e5e0;
--bad:#b42318;--warn:#9a5b00;color-scheme:light}
@media (prefers-color-scheme:dark){:root{--bg:#111110;--ink:#f4f1ec;--muted:#a19a92;--faint:#3d3b37;--line:#262523;
--bad:#ff7a6b;--warn:#f0c04f;color-scheme:dark}}
*{box-sizing:border-box}
html{-webkit-text-size-adjust:100%}
body{margin:0;min-height:100vh;display:grid;place-items:center;padding:48px 24px;background:var(--bg);color:var(--ink);
font:16px/1.55 system-ui,-apple-system,"Segoe UI",Roboto,"Noto Sans",Ubuntu,sans-serif;-webkit-font-smoothing:antialiased}
main{width:100%;max-width:540px}
.security,.address{--tone:var(--bad)}
.rate{--tone:var(--warn)}
.code{margin:0 0 0 -.06em;font-size:96px;line-height:1;font-weight:200;letter-spacing:-.05em;color:var(--tone);font-variant-numeric:tabular-nums}
h1{margin:28px 0 0;font-size:26px;line-height:1.25;font-weight:600;letter-spacing:-.015em;text-wrap:balance}
.lead{margin:10px 0 0;color:var(--muted);font-size:17px;text-wrap:pretty}
.retry{display:flex;flex-wrap:wrap;align-items:center;gap:12px 18px;margin-top:28px}
.btn{display:inline-flex;align-items:center;gap:8px;min-height:44px;padding:0 20px;border-radius:999px;background:var(--ink);color:var(--bg);
font-weight:600;font-size:15px;text-decoration:none}
.btn svg{width:16px;height:16px}
a:focus-visible{outline:2px solid var(--tone);outline-offset:3px}
.wait{margin:0;font-size:14px;color:var(--muted)}
.trace{display:flex;align-items:center;gap:10px;margin:40px 0 0;padding:0;list-style:none;font-size:13px;color:var(--muted);white-space:nowrap}
.trace li{display:flex;align-items:center;gap:8px}
.trace .wire{flex:1;min-width:16px;height:1px;background:var(--muted)}
.trace .wire.cut{background:repeating-linear-gradient(90deg,var(--faint) 0 4px,transparent 4px 8px)}
.dot{width:8px;height:8px;border-radius:50%;background:var(--ink)}
.dot.off{background:none;box-shadow:inset 0 0 0 1.5px var(--faint)}
.stop{display:grid;place-items:center;width:18px;height:18px;border-radius:50%;background:var(--tone);color:var(--bg)}
.stop svg{width:10px;height:10px}
.trace .you{color:var(--ink)}
.trace .hit{color:var(--tone);font-weight:600}
dl{margin:20px 0 0;padding:20px 0 0;border-top:1px solid var(--line);display:grid;grid-template-columns:7.5em minmax(0,1fr);gap:8px 16px;font-size:14px}
dl div{display:contents}
dt{color:var(--muted)}
dd{margin:0;overflow-wrap:anywhere}
.mono{font-family:ui-monospace,SFMono-Regular,Menlo,Consolas,"Liberation Mono",monospace;font-size:13.5px}
.rid{user-select:all}
.help{margin:24px 0 0;font-size:14px;color:var(--muted)}
.help a{color:var(--ink);text-underline-offset:3px}
@media (max-width:520px){body{padding:56px 24px 32px;place-items:start center}.code{font-size:72px}h1{margin-top:20px;font-size:23px}
.lead{font-size:16px}.retry .btn{width:100%;justify-content:center}dl{grid-template-columns:minmax(0,1fr);gap:0}dd{margin-bottom:10px}
.trace .sub{display:none}}
@media (prefers-reduced-motion:no-preference){.btn{transition:opacity .15s}.btn:hover{opacity:.85}}
"#;

const SVG_CROSS: &str = r#"<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="3.2" stroke-linecap="round" aria-hidden="true"><path d="M6 6l12 12M18 6L6 18"/></svg>"#;
const SVG_PAUSE: &str = r#"<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="3.2" stroke-linecap="round" aria-hidden="true"><path d="M9 6v12M15 6v12"/></svg>"#;
const SVG_RELOAD: &str = r#"<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M20 11a8 8 0 1 0-2.3 5.7"/><path d="M20 4v7h-7"/></svg>"#;

fn builtin(
    w: &Words,
    reason: Reason,
    req: &Request<'_>,
    url: &str,
    time: &str,
    help: &str,
) -> String {
    let i = reason.index();
    let (mark, stop) = match reason {
        Reason::Security | Reason::Address => (SVG_CROSS, w.refused),
        Reason::Rate => (SVG_PAUSE, w.held),
    };
    // A limit offers to load the same URL again (an empty href is this document's URL,
    // query included); the wait comes from its Retry-After.
    let retry = match reason {
        Reason::Rate => format!(
            "<div class=\"retry\"><a class=\"btn\" href=\"\">{SVG_RELOAD}{}</a>{}</div>\n",
            escape(w.retry),
            req.retry_after.map_or(String::new(), |s| format!(
                "<p class=\"wait\">{}</p>",
                escape(&w.wait(s))
            )),
        ),
        _ => String::new(),
    };
    format!(
        "<!DOCTYPE html>\n<html lang=\"{lang}\">\n<head>\n<meta charset=\"utf-8\">\n\
         <meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\n\
         <meta name=\"robots\" content=\"noindex\">\n<title>{status} · {title}</title>\n\
         <style>{STYLE}</style>\n</head>\n<body>\n<main class=\"{word}\">\n\
         <p class=\"code\">{status}</p>\n<h1>{title}</h1>\n<p class=\"lead\">{message}</p>\n\
         {retry}\
         <ol class=\"trace\" aria-label=\"{you} → {stop} → {site}: {passed}\">\n\
         <li class=\"you\"><span class=\"dot\"></span>{you}</li>\n\
         <li class=\"wire\" aria-hidden=\"true\"></li>\n\
         <li class=\"hit\"><span class=\"stop\">{mark}</span>{stop}</li>\n\
         <li class=\"wire cut\" aria-hidden=\"true\"></li>\n\
         <li><span class=\"dot off\"></span><span>{site}<span class=\"sub\"> · {passed_lower}</span></span></li>\n\
         </ol>\n<dl>\n\
         <div><dt>{l_url}</dt><dd class=\"mono\">{url}</dd></div>\n\
         <div><dt>{l_time}</dt><dd>{time}</dd></div>\n\
         <div><dt>{l_rid}</dt><dd class=\"mono rid\">{rid}</dd></div>\n\
         </dl>\n<p class=\"help\">{help}</p>\n</main>\n</body>\n</html>\n",
        lang = w.code,
        status = req.status,
        title = escape(w.title[i]),
        message = escape(w.message[i]),
        word = reason.word(),
        l_url = escape(w.url),
        url = escape(url),
        l_time = escape(w.time),
        time = escape(time),
        l_rid = escape(w.request_id),
        rid = escape(req.request_id),
        you = escape(w.you),
        stop = escape(stop),
        site = escape(w.site),
        passed = escape(w.passed),
        passed_lower = escape(&lower_first(w.passed)),
    )
}

/// "Not contacted" as it reads after "Website · ".
fn lower_first(s: &str) -> String {
    let mut c = s.chars();
    c.next()
        .map_or(String::new(), |f| f.to_lowercase().chain(c).collect())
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
            retry_after: None,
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
            ("bots:ai_training", 403, Some(Reason::Security)),
            ("bots:fake_search_engine", 403, Some(Reason::Security)),
            ("bots:scripts", 429, None),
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
        assert_eq!(
            header(&r, &header::CACHE_CONTROL),
            Some("no-store, no-transform")
        );
        assert_eq!(header(&r, &header::CONTENT_LANGUAGE), Some("id"));
        assert!(
            header(&r, &header::CONTENT_SECURITY_POLICY)
                .unwrap()
                .starts_with("default-src 'none'")
        );
        // A refusal offers no retry.
        assert!(!html.contains("class=\"btn\""), "{html}");
        let en = p.render(Reason::Rate, &request("/", None, Some("en-GB")));
        assert!(text(&en).contains("Too many requests"));
        assert!(text(&en).contains("class=\"rate\""));
        // A limit offers to try again, and says when only if it knows.
        assert!(text(&en).contains("<a class=\"btn\" href=\"\">"));
        assert!(!text(&en).contains("You can try again in"));
        let addr = p.render(Reason::Address, &request("/", None, None));
        assert!(text(&addr).contains("network address"));
    }

    #[test]
    fn a_limit_says_when_to_try_again() {
        let p = page("{}");
        let mut req = request("/cart", None, None);
        req.status = 429;
        for (secs, en, id) in [
            (0, "in 1 second.", "dalam 1 detik."),
            (1, "in 1 second.", "dalam 1 detik."),
            (60, "in 60 seconds.", "dalam 60 detik."),
            (119, "in 119 seconds.", "dalam 119 detik."),
            (120, "in 2 minutes.", "dalam 2 menit."),
            (121, "in 3 minutes.", "dalam 3 menit."),
            (3600, "in 60 minutes.", "dalam 60 menit."),
        ] {
            req.retry_after = Some(secs);
            req.accept_language = None;
            let html = text(&p.render(Reason::Rate, &req)).to_owned();
            assert!(
                html.contains(&format!("You can try again {en}")),
                "{secs}: {html}"
            );
            req.accept_language = Some(b"id");
            let html = text(&p.render(Reason::Rate, &req)).to_owned();
            assert!(
                html.contains(&format!("Anda bisa mencoba lagi {id}")),
                "{secs}"
            );
            assert!(html.contains(">Coba lagi</a>"));
        }
        // A refusal with a Retry-After (none today) still offers no retry.
        let html = text(&p.render(Reason::Address, &req)).to_owned();
        assert!(!html.contains("class=\"btn\""));
        // JSON carries it for a limit only.
        req.accept = Some(b"application/json");
        req.retry_after = Some(60);
        let v: serde_json::Value =
            serde_json::from_slice(&p.render(Reason::Rate, &req).body).unwrap();
        assert_eq!(v["retry_after"], 60);
        assert_eq!(v["error"], "too_many_requests");
        let v: serde_json::Value =
            serde_json::from_slice(&p.render(Reason::Security, &req).body).unwrap();
        assert!(v.get("retry_after").is_none());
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
