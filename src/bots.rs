//! `bots`: known bots by kind, recognised by their User-Agent: AI training crawlers, AI
//! assistants and AI search, search engines, SEO crawlers, and scripts (HTTP libraries and
//! tools). Each kind is allowed, counted (`log`) or refused per site.
//!
//! A User-Agent is easy to fake, so the list keeps out the bots that say who they are; for
//! the ones that lie, CrowdSec's behaviour scenarios and `rate_limit` are the tools. One lie
//! is checked: a client naming a search engine (Googlebot, Bingbot, Applebot, YandexBot,
//! Baiduspider, PetalBot) is refused unless its address's reverse DNS name belongs to that
//! engine and that name resolves back to the address, the check Google and Bing document.
//! Answers are cached per address (6 h when genuine, 1 h when fake); at most 16 checks run at
//! once, and a check that cannot finish (DNS down, too many at once) lets the request
//! through rather than refusing a real crawler.
//!
//! The names are matched case-insensitively anywhere in the User-Agent, the leftmost one
//! winning. The list follows the ai.robots.txt project's and the operators' own pages.

use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};

use aho_corasick::{AhoCorasick, MatchKind};
use async_trait::async_trait;
use http::header;
use prometheus::IntCounter;
use serde_json::{Value, json};
use tokio::sync::Semaphore;

use crate::config::{BotAction, BotsConfig};
use crate::dns::{LookupError, Resolver};
use crate::metrics;
use crate::plugin::{CheckRequest, Gate, Local, Plugin, UpstreamEdits};
use crate::rules::{Matcher, RequestView};

/// A kind of bot, as `bots:` names it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    AiTraining,
    AiAssistants,
    SearchEngines,
    Seo,
    Scripts,
    NoUserAgent,
}

impl Kind {
    pub const ALL: [Kind; 6] = [
        Kind::AiTraining,
        Kind::AiAssistants,
        Kind::SearchEngines,
        Kind::Seo,
        Kind::Scripts,
        Kind::NoUserAgent,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Kind::AiTraining => "ai_training",
            Kind::AiAssistants => "ai_assistants",
            Kind::SearchEngines => "search_engines",
            Kind::Seo => "seo",
            Kind::Scripts => "scripts",
            Kind::NoUserAgent => "no_user_agent",
        }
    }

    /// The access log's `blocked_by`.
    fn blocked_by(self) -> &'static str {
        match self {
            Kind::AiTraining => "bots:ai_training",
            Kind::AiAssistants => "bots:ai_assistants",
            Kind::SearchEngines => "bots:search_engines",
            Kind::Seo => "bots:seo",
            Kind::Scripts => "bots:scripts",
            Kind::NoUserAgent => "bots:no_user_agent",
        }
    }

    fn index(self) -> usize {
        self as usize
    }
}

/// The reverse DNS domains of a search engine's crawlers.
const GOOGLE: &[&str] = &["googlebot.com", "google.com", "googleusercontent.com"];
const BING: &[&str] = &["search.msn.com"];
const APPLE: &[&str] = &["applebot.apple.com"];
const YANDEX: &[&str] = &["yandex.ru", "yandex.net", "yandex.com"];
const BAIDU: &[&str] = &["baidu.com", "baidu.jp"];
const PETAL: &[&str] = &["petalsearch.com"];

/// A known bot: the name shown, the lowercase text that identifies it in a User-Agent, its
/// kind, and for search engines the domains its addresses reverse-resolve to (empty: the
/// operator publishes no such names, so it is not checked).
pub struct Agent {
    pub name: &'static str,
    token: &'static str,
    pub kind: Kind,
    domains: &'static [&'static str],
}

const fn a(name: &'static str, token: &'static str, kind: Kind) -> Agent {
    Agent {
        name,
        token,
        kind,
        domains: &[],
    }
}

const fn se(name: &'static str, token: &'static str, domains: &'static [&'static str]) -> Agent {
    Agent {
        name,
        token,
        kind: Kind::SearchEngines,
        domains,
    }
}

use Kind::{AiAssistants, AiTraining, Scripts, Seo};

pub static AGENTS: &[Agent] = &[
    // Training crawlers.
    a("GPTBot", "gptbot", AiTraining),
    a("ClaudeBot", "claudebot", AiTraining),
    a("anthropic-ai", "anthropic-ai", AiTraining),
    a("CCBot", "ccbot", AiTraining),
    a("Bytespider", "bytespider", AiTraining),
    a("Amazonbot", "amazonbot", AiTraining),
    a("meta-externalagent", "meta-externalagent", AiTraining),
    a("FacebookBot", "facebookbot", AiTraining),
    a("Diffbot", "diffbot", AiTraining),
    a(
        "cohere-training-data-crawler",
        "cohere-training-data-crawler",
        AiTraining,
    ),
    a("AI2Bot", "ai2bot", AiTraining),
    a("omgili", "omgili", AiTraining),
    a("PanguBot", "pangubot", AiTraining),
    a("Timpibot", "timpibot", AiTraining),
    a("ImagesiftBot", "imagesiftbot", AiTraining),
    a("img2dataset", "img2dataset", AiTraining),
    a("DeepSeekBot", "deepseekbot", AiTraining),
    a("ICC-Crawler", "icc-crawler", AiTraining),
    a("Brightbot", "brightbot", AiTraining),
    a("FriendlyCrawler", "friendlycrawler", AiTraining),
    a("iaskspider", "iaskspider", AiTraining),
    a("VelenPublicWebCrawler", "velenpublicwebcrawler", AiTraining),
    a("Webzio-Extended", "webzio-extended", AiTraining),
    a("Kangaroo Bot", "kangaroo bot", AiTraining),
    a("Sidetrade indexer bot", "sidetrade indexer bot", AiTraining),
    a("TikTokSpider", "tiktokspider", AiTraining),
    a(
        "LAION-HuggingFace-Processor",
        "laion-huggingface-processor",
        AiTraining,
    ),
    a("Crawlspace", "crawlspace", AiTraining),
    // Fetchers acting for a person, and AI search.
    a("ChatGPT-User", "chatgpt-user", AiAssistants),
    a("OAI-SearchBot", "oai-searchbot", AiAssistants),
    a("Claude-User", "claude-user", AiAssistants),
    a("Claude-SearchBot", "claude-searchbot", AiAssistants),
    a("Claude-Web", "claude-web", AiAssistants),
    a("PerplexityBot", "perplexitybot", AiAssistants),
    a("Perplexity-User", "perplexity-user", AiAssistants),
    a("MistralAI-User", "mistralai-user", AiAssistants),
    a("DuckAssistBot", "duckassistbot", AiAssistants),
    a("Meta-ExternalFetcher", "meta-externalfetcher", AiAssistants),
    a("Gemini-Deep-Research", "gemini-deep-research", AiAssistants),
    a("Google-NotebookLM", "google-notebooklm", AiAssistants),
    a("YouBot", "youbot", AiAssistants),
    a("PhindBot", "phindbot", AiAssistants),
    a("cohere-ai", "cohere-ai", AiAssistants),
    a("Andibot", "andibot", AiAssistants),
    // Search engines.
    se("Googlebot", "googlebot", GOOGLE),
    se("Google-InspectionTool", "google-inspectiontool", GOOGLE),
    se("GoogleOther", "googleother", GOOGLE),
    se("AdsBot-Google", "adsbot-google", GOOGLE),
    se("Mediapartners-Google", "mediapartners-google", GOOGLE),
    se("Storebot-Google", "storebot-google", GOOGLE),
    se("APIs-Google", "apis-google", GOOGLE),
    se("Bingbot", "bingbot", BING),
    se("BingPreview", "bingpreview", BING),
    se("AdIdxBot", "adidxbot", BING),
    se("msnbot", "msnbot", BING),
    se("Applebot", "applebot", APPLE),
    se("YandexBot", "yandex.com/bots", YANDEX),
    se("Baiduspider", "baiduspider", BAIDU),
    se("PetalBot", "petalbot", PETAL),
    se("DuckDuckBot", "duckduckbot", &[]),
    se("SeznamBot", "seznambot", &[]),
    // SEO and marketing crawlers.
    a("AhrefsBot", "ahrefsbot", Seo),
    a("AhrefsSiteAudit", "ahrefssiteaudit", Seo),
    a("SemrushBot", "semrushbot", Seo),
    a("SiteAuditBot", "siteauditbot", Seo),
    a("MJ12bot", "mj12bot", Seo),
    a("DotBot", "dotbot", Seo),
    a("BLEXBot", "blexbot", Seo),
    a("DataForSeoBot", "dataforseobot", Seo),
    a("SerpstatBot", "serpstatbot", Seo),
    a("Barkrowler", "barkrowler", Seo),
    a("rogerbot", "rogerbot", Seo),
    a("Screaming Frog SEO Spider", "screaming frog", Seo),
    a("MegaIndex", "megaindex", Seo),
    a("SEOkicks", "seokicks", Seo),
    a("SISTRIX", "sistrix", Seo),
    // HTTP libraries and tools.
    a("curl", "curl/", Scripts),
    a("Wget", "wget/", Scripts),
    a("python-requests", "python-requests/", Scripts),
    a("Python-urllib", "python-urllib/", Scripts),
    a("python-httpx", "python-httpx/", Scripts),
    a("aiohttp", "aiohttp/", Scripts),
    a("Go-http-client", "go-http-client/", Scripts),
    a("Java", "java/", Scripts),
    a("okhttp", "okhttp/", Scripts),
    a("axios", "axios/", Scripts),
    a("node-fetch", "node-fetch/", Scripts),
    a("undici", "undici", Scripts),
    a("libwww-perl", "libwww-perl/", Scripts),
    a("Scrapy", "scrapy/", Scripts),
    a("HeadlessChrome", "headlesschrome/", Scripts),
    a("PhantomJS", "phantomjs/", Scripts),
    a("Apache-HttpClient", "apache-httpclient/", Scripts),
    a("GuzzleHttp", "guzzlehttp/", Scripts),
    a("colly", "gocolly", Scripts),
    a("HTTPie", "httpie/", Scripts),
    a("PostmanRuntime", "postmanruntime/", Scripts),
    a("PowerShell", "powershell/", Scripts),
];

static FINDER: LazyLock<AhoCorasick> = LazyLock::new(|| {
    AhoCorasick::builder()
        .ascii_case_insensitive(true)
        .match_kind(MatchKind::LeftmostLongest)
        .build(AGENTS.iter().map(|a| a.token))
        .expect("bot names build an automaton")
});

/// The known bot a User-Agent names, if any.
pub fn classify(user_agent: &[u8]) -> Option<&'static Agent> {
    FINDER
        .find(user_agent)
        .map(|m| &AGENTS[m.pattern().as_usize()])
}

// ---- what was seen, for the console ----

/// Since start: per known bot, and once more for requests without a User-Agent.
struct Seen {
    requests: AtomicU64,
    blocked: AtomicU64,
    logged: AtomicU64,
    /// Clients that named this search engine from an address that is not its.
    fake: AtomicU64,
    /// Unix seconds of the last request.
    last: AtomicU64,
}

static SEEN: LazyLock<Vec<Seen>> = LazyLock::new(|| {
    (0..=AGENTS.len())
        .map(|_| Seen {
            requests: AtomicU64::new(0),
            blocked: AtomicU64::new(0),
            logged: AtomicU64::new(0),
            fake: AtomicU64::new(0),
            last: AtomicU64::new(0),
        })
        .collect()
});

fn seen(agent: Option<&'static Agent>) -> &'static Seen {
    let i = match agent {
        Some(a) => (a as *const Agent as usize - AGENTS.as_ptr() as usize) / size_of::<Agent>(),
        None => AGENTS.len(),
    };
    &SEEN[i]
}

/// Every known bot seen since start, with its counts, busiest first.
pub fn seen_agents() -> Vec<Value> {
    let mut out: Vec<(u64, Value)> = Vec::new();
    let row = |name: &str, kind: Kind, s: &Seen| {
        json!({
            "name": name,
            "kind": kind.name(),
            "requests": s.requests.load(Relaxed),
            "blocked": s.blocked.load(Relaxed),
            "logged": s.logged.load(Relaxed),
            "fake": s.fake.load(Relaxed),
            "last_seen": s.last.load(Relaxed),
        })
    };
    for (i, a) in AGENTS.iter().enumerate() {
        let s = &SEEN[i];
        let n = s.requests.load(Relaxed);
        if n > 0 {
            out.push((n, row(a.name, a.kind, s)));
        }
    }
    let s = &SEEN[AGENTS.len()];
    let n = s.requests.load(Relaxed);
    if n > 0 {
        out.push((n, row("No User-Agent", Kind::NoUserAgent, s)));
    }
    out.sort_by_key(|a| std::cmp::Reverse(a.0));
    out.into_iter().map(|(_, v)| v).collect()
}

/// The known bots by kind, for the console's reference list.
pub fn catalogue() -> Value {
    let mut by: Vec<(&str, Vec<&str>)> = Kind::ALL[..5]
        .iter()
        .map(|k| (k.name(), Vec::new()))
        .collect();
    for a in AGENTS {
        by[a.kind.index()].1.push(a.name);
    }
    Value::Object(
        by.into_iter()
            .map(|(k, v)| (k.to_string(), json!(v)))
            .collect(),
    )
}

fn now_secs() -> u64 {
    crate::timefmt::now_secs()
}

// ---- search engine verification ----

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Verdict {
    Genuine,
    Fake,
    /// The check could not finish; the request is let through.
    Unknown,
}

const CACHE_MAX: usize = 8192;

/// Verdicts by address and engine (its first domain), with when they expire.
type Verdicts = HashMap<(IpAddr, &'static str), (Verdict, Instant)>;

static VERDICTS: LazyLock<Mutex<Verdicts>> = LazyLock::new(Default::default);

/// Checks running at once; more are not started (the request passes unchecked).
static CHECKS: LazyLock<Arc<Semaphore>> = LazyLock::new(|| Arc::new(Semaphore::new(16)));

fn cached(ip: IpAddr, domains: &'static [&'static str]) -> Option<Verdict> {
    let map = VERDICTS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    map.get(&(ip, domains[0]))
        .filter(|(_, until)| *until > Instant::now())
        .map(|(v, _)| *v)
}

fn remember(ip: IpAddr, domains: &'static [&'static str], v: Verdict) {
    let ttl = match v {
        Verdict::Genuine => Duration::from_secs(6 * 3600),
        Verdict::Fake => Duration::from_secs(3600),
        Verdict::Unknown => Duration::from_secs(60),
    };
    let now = Instant::now();
    let mut map = VERDICTS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if map.len() >= CACHE_MAX {
        map.retain(|_, (_, until)| *until > now);
        // Still full of live answers: drop the ones closest to expiring.
        if map.len() >= CACHE_MAX {
            let mut by_expiry: Vec<_> = map.iter().map(|(k, (_, u))| (*u, *k)).collect();
            by_expiry.sort_unstable_by_key(|(u, _)| *u);
            for (_, k) in by_expiry.into_iter().take(CACHE_MAX / 8) {
                map.remove(&k);
            }
        }
    }
    map.insert((ip, domains[0]), (v, now + ttl));
}

/// Reverse DNS, then forward: genuine when a PTR name under one of `domains` resolves back
/// to `ip`.
fn dns_verdict(r: &Resolver, ip: IpAddr, domains: &[&str]) -> Verdict {
    let ip = ip.to_canonical();
    let names = match r.reverse(ip) {
        Ok(n) => n,
        Err(LookupError::NoAddress(_)) => return Verdict::Fake,
        Err(LookupError::Failed(_)) => return Verdict::Unknown,
    };
    let ours: Vec<&String> = names
        .iter()
        .filter(|n| {
            domains.iter().any(|d| {
                n.len() > d.len() && n.ends_with(d) && n.as_bytes()[n.len() - d.len() - 1] == b'.'
            })
        })
        .collect();
    if ours.is_empty() {
        return Verdict::Fake;
    }
    // Without AAAA answers an IPv6 crawler cannot be confirmed; it is not called fake.
    if ip.is_ipv6() && !r.asks_ipv6() {
        return Verdict::Unknown;
    }
    let mut unsure = false;
    for name in ours {
        match r.lookup(name, 0) {
            Ok(addrs) if addrs.iter().any(|a| a.ip().to_canonical() == ip) => {
                return Verdict::Genuine;
            }
            Ok(_) | Err(LookupError::NoAddress(_)) => {}
            Err(LookupError::Failed(_)) => unsure = true,
        }
    }
    if unsure {
        Verdict::Unknown
    } else {
        Verdict::Fake
    }
}

async fn verify(resolver: Arc<Resolver>, ip: IpAddr, domains: &'static [&'static str]) -> Verdict {
    if let Some(v) = cached(ip, domains) {
        return v;
    }
    let Ok(permit) = CHECKS.clone().try_acquire_owned() else {
        return Verdict::Unknown;
    };
    let job = tokio::task::spawn_blocking(move || {
        let _permit = permit;
        dns_verdict(&resolver, ip, domains)
    });
    let v = match tokio::time::timeout(Duration::from_secs(3), job).await {
        Ok(Ok(v)) => v,
        _ => Verdict::Unknown,
    };
    remember(ip, domains, v);
    v
}

// ---- the plugin ----

struct Counters {
    allow: IntCounter,
    log: IntCounter,
    block: IntCounter,
}

pub struct Bots {
    actions: [BotAction; 6],
    verify: bool,
    status: u16,
    matcher: Option<Matcher>,
    resolver: Arc<Resolver>,
    counters: Vec<Counters>,
    fake: IntCounter,
    site: Arc<str>,
    describe: Value,
}

impl Bots {
    pub fn new(
        c: &BotsConfig,
        site: &str,
        index: usize,
        resolver: Arc<Resolver>,
    ) -> Result<Bots, String> {
        if !(400..=599).contains(&c.status) {
            return Err(format!("status {} must be 4xx or 5xx", c.status));
        }
        let actions = [
            c.ai_training,
            c.ai_assistants,
            c.search_engines,
            c.seo,
            c.scripts,
            c.no_user_agent,
        ];
        let counters = Kind::ALL
            .iter()
            .map(|k| Counters {
                allow: metrics::BOTS.with_label_values(&[site, k.name(), "allow"]),
                log: metrics::BOTS.with_label_values(&[site, k.name(), "log"]),
                block: metrics::BOTS.with_label_values(&[site, k.name(), "block"]),
            })
            .collect();
        let mut policy = serde_json::Map::new();
        for k in Kind::ALL {
            policy.insert(k.name().into(), json!(action_name(actions[k.index()])));
        }
        Ok(Bots {
            actions,
            verify: c.verify_search_engines,
            status: c.status,
            matcher: c.matcher.as_ref().map(Matcher::compile).transpose()?,
            resolver,
            counters,
            fake: metrics::BOTS.with_label_values(&[site, "search_engines", "fake"]),
            site: Arc::from(site),
            describe: json!({
                "kind": "bots",
                "index": index,
                "policy": policy,
                "verify_search_engines": c.verify_search_engines,
                "status": c.status,
                "match": c.matcher.as_ref().map(|m| m.summary()),
            }),
        })
    }

    /// Count the request and answer it as the kind's action says.
    fn act(
        &self,
        kind: Kind,
        agent: Option<&'static Agent>,
        client: Option<IpAddr>,
    ) -> Option<Local> {
        let s = seen(agent);
        s.requests.fetch_add(1, Relaxed);
        s.last.store(now_secs(), Relaxed);
        let c = &self.counters[kind.index()];
        match self.actions[kind.index()] {
            BotAction::Allow => {
                c.allow.inc();
                None
            }
            BotAction::Log => {
                c.log.inc();
                s.logged.fetch_add(1, Relaxed);
                if crate::exploits::may_log() {
                    log::warn!(
                        "bots: {} seen (log mode): site {}, client {}, {}",
                        kind.name(),
                        self.site,
                        client.map_or_else(|| "-".to_owned(), |c| c.to_string()),
                        agent.map_or("no User-Agent", |a| a.name),
                    );
                }
                None
            }
            BotAction::Block => {
                c.block.inc();
                s.blocked.fetch_add(1, Relaxed);
                let mut l = Local::status(self.status);
                l.blocked_by = Some(kind.blocked_by());
                Some(l)
            }
        }
    }

    fn refuse_fake(&self, agent: &'static Agent) -> Local {
        let s = seen(Some(agent));
        s.requests.fetch_add(1, Relaxed);
        s.fake.fetch_add(1, Relaxed);
        s.blocked.fetch_add(1, Relaxed);
        s.last.store(now_secs(), Relaxed);
        self.fake.inc();
        let mut l = Local::status(self.status);
        l.blocked_by = Some("bots:fake_search_engine");
        l
    }

    /// The agent to verify, when this request needs it.
    fn to_verify(&self, agent: &'static Agent, client: Option<IpAddr>) -> Option<IpAddr> {
        // A refused kind needs no check: genuine or not, the answer is the same.
        (self.verify
            && agent.kind == Kind::SearchEngines
            && !agent.domains.is_empty()
            && self.actions[Kind::SearchEngines.index()] != BotAction::Block)
            .then_some(client)
            .flatten()
    }
}

fn action_name(a: BotAction) -> &'static str {
    match a {
        BotAction::Allow => "allow",
        BotAction::Log => "log",
        BotAction::Block => "block",
    }
}

fn user_agent(h: &http::HeaderMap) -> Option<&[u8]> {
    h.get(header::USER_AGENT)
        .map(|v| v.as_bytes())
        .filter(|v| !v.iter().all(u8::is_ascii_whitespace))
}

#[async_trait]
impl Plugin for Bots {
    fn name(&self) -> &'static str {
        "bots"
    }

    fn needs_path(&self) -> bool {
        self.matcher.is_some()
    }

    fn describe(&self) -> Option<Value> {
        Some(self.describe.clone())
    }

    fn gate(&self, req: &RequestView<'_>, _held: &mut Vec<crate::limits::Held>) -> Gate {
        if self.matcher.as_ref().is_some_and(|m| !m.is_match(req)) {
            return Gate::Pass;
        }
        let Some(ua) = user_agent(req.headers) else {
            return self
                .act(Kind::NoUserAgent, None, req.client)
                .map_or(Gate::Pass, Gate::Answer);
        };
        let Some(agent) = classify(ua) else {
            return Gate::Pass;
        };
        if let Some(ip) = self.to_verify(agent, req.client) {
            match cached(ip, agent.domains) {
                Some(Verdict::Fake) => return Gate::Answer(self.refuse_fake(agent)),
                Some(_) => {}
                None => return Gate::Check,
            }
        }
        self.act(agent.kind, Some(agent), req.client)
            .map_or(Gate::Pass, Gate::Answer)
    }

    async fn check(&self, req: &CheckRequest<'_>) -> Result<UpstreamEdits, Local> {
        let agent = user_agent(&req.req.headers).and_then(classify);
        let Some(agent) = agent else {
            return Ok(Vec::new());
        };
        if let Some(ip) = self.to_verify(agent, req.client)
            && verify(self.resolver.clone(), ip, agent.domains).await == Verdict::Fake
        {
            return Err(self.refuse_fake(agent));
        }
        match self.act(agent.kind, Some(agent), req.client) {
            Some(l) => Err(l),
            None => Ok(Vec::new()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::parse;
    use crate::dns::testserver::{Reply, spawn};
    use crate::plugin::Chain;
    use http::{HeaderMap, HeaderValue, Method};

    #[test]
    fn classifies_by_name_anywhere_ignoring_case() {
        let k = |ua: &str| classify(ua.as_bytes()).map(|a| (a.name, a.kind));
        assert_eq!(
            k(
                "Mozilla/5.0 AppleWebKit/537.36 (KHTML, like Gecko; compatible; GPTBot/1.2; +https://openai.com/gptbot)"
            ),
            Some(("GPTBot", Kind::AiTraining))
        );
        assert_eq!(
            k("Mozilla/5.0 (compatible; ClaudeBot/1.0; +claudebot@anthropic.com)"),
            Some(("ClaudeBot", Kind::AiTraining))
        );
        assert_eq!(
            k("Mozilla/5.0 (compatible; Claude-User/1.0)"),
            Some(("Claude-User", Kind::AiAssistants))
        );
        assert_eq!(
            k("Mozilla/5.0 (compatible; Googlebot/2.1; +http://www.google.com/bot.html)"),
            Some(("Googlebot", Kind::SearchEngines))
        );
        assert_eq!(
            k("Mozilla/5.0 (compatible; YandexBot/3.0; +http://yandex.com/bots)"),
            Some(("YandexBot", Kind::SearchEngines))
        );
        assert_eq!(
            k("Mozilla/5.0 (compatible; AhrefsBot/7.0; +http://ahrefs.com/robot/)"),
            Some(("AhrefsBot", Kind::Seo))
        );
        assert_eq!(
            k("python-requests/2.32.3"),
            Some(("python-requests", Kind::Scripts))
        );
        assert_eq!(k("CURL/8.5.0"), Some(("curl", Kind::Scripts)));
        assert_eq!(
            k("Go-http-client/1.1"),
            Some(("Go-http-client", Kind::Scripts))
        );
        // Browsers, including Yandex's own and headless-looking names that are not, are not bots.
        assert_eq!(
            k("Mozilla/5.0 (X11; Linux x86_64; rv:133.0) Gecko/20100101 Firefox/133.0"),
            None
        );
        assert_eq!(
            k(
                "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/130.0 YaBrowser/24.10 Safari/537.36"
            ),
            None
        );
        assert_eq!(k("Dart/3.12 (dart:io)"), None);
        // Every name is matched by its own token.
        for a in AGENTS {
            assert_eq!(
                classify(a.token.as_bytes()).map(|x| x.name),
                Some(a.name),
                "{}",
                a.name
            );
        }
    }

    fn chain(site: &str, yaml: &str, resolver: Resolver) -> Chain {
        let cfg = parse(&format!(
            "sites:\n  - id: {site}\n    hosts: [t]\n    upstream: http://127.0.0.1:1\n    plugins:\n{yaml}"
        ))
        .unwrap();
        Chain::build(
            &cfg.sites[0].plugins,
            site,
            None,
            &Arc::new(resolver),
            &mut Vec::new(),
            &mut crate::plugin::no_upstreams,
        )
        .unwrap()
    }

    fn view<'a>(client: &str, headers: &'a HeaderMap, method: &'a Method) -> RequestView<'a> {
        RequestView {
            method,
            https: true,
            host: "t",
            client: client.parse().ok(),
            path: b"/",
            uri: b"/",
            query: b"",
            headers,
        }
    }

    fn ua(s: &str) -> HeaderMap {
        let mut h = HeaderMap::new();
        h.insert(header::USER_AGENT, HeaderValue::from_str(s).unwrap());
        h
    }

    #[test]
    fn defaults_refuse_training_crawlers_only() {
        let c = chain("bots-defaults", "      - bots:\n", Resolver::System);
        let get = Method::GET;
        let mut held = Vec::new();
        let r = c
            .request(
                &view(
                    "192.0.2.1",
                    &ua("Mozilla/5.0 (compatible; GPTBot/1.2)"),
                    &get,
                ),
                &mut held,
            )
            .unwrap();
        assert_eq!((r.status, r.blocked_by), (403, Some("bots:ai_training")));
        for allowed in [
            "ChatGPT-User/1.0",
            "AhrefsBot/7.0",
            "curl/8.5.0",
            "Mozilla/5.0 Firefox/133.0",
        ] {
            assert!(
                c.request(&view("192.0.2.1", &ua(allowed), &get), &mut held)
                    .is_none(),
                "{allowed}"
            );
        }
        assert!(
            c.request(&view("192.0.2.1", &HeaderMap::new(), &get), &mut held)
                .is_none()
        );
    }

    #[test]
    fn each_kind_follows_its_action_and_match() {
        let c = chain(
            "bots-kinds",
            "      - bots: { ai_training: log, seo: block, scripts: block, no_user_agent: block, status: 429, match: { path: { prefix: /api } } }\n",
            Resolver::System,
        );
        let get = Method::GET;
        let mut held = Vec::new();
        let api = |ip: &str, h: &HeaderMap| {
            let v = RequestView {
                path: b"/api/x",
                uri: b"/api/x",
                ..view(ip, h, &get)
            };
            c.request(&v, &mut Vec::new())
        };
        assert!(api("192.0.2.1", &ua("GPTBot/1.2")).is_none());
        assert_eq!(
            api("192.0.2.1", &ua("SemrushBot/7")).unwrap().blocked_by,
            Some("bots:seo")
        );
        assert_eq!(api("192.0.2.1", &ua("Wget/1.21")).unwrap().status, 429);
        assert_eq!(
            api("192.0.2.1", &HeaderMap::new()).unwrap().blocked_by,
            Some("bots:no_user_agent")
        );
        assert_eq!(
            api("192.0.2.1", &ua("   ")).unwrap().blocked_by,
            Some("bots:no_user_agent")
        );
        // Outside the match, nothing is looked at.
        assert!(
            c.request(&view("192.0.2.1", &ua("Wget/1.21"), &get), &mut held)
                .is_none()
        );
    }

    #[test]
    fn bad_settings() {
        let err = |yaml: &str| {
            let cfg = parse(&format!(
                "sites:\n  - id: x\n    hosts: [t]\n    upstream: http://127.0.0.1:1\n    plugins:\n{yaml}"
            ));
            match cfg {
                Err(e) => e,
                Ok(cfg) => match Chain::build(
                    &cfg.sites[0].plugins,
                    "x",
                    None,
                    &Arc::new(Resolver::System),
                    &mut Vec::new(),
                    &mut crate::plugin::no_upstreams,
                ) {
                    Ok(_) => panic!("built"),
                    Err(e) => e,
                },
            }
        };
        assert!(err("      - bots: { status: 200 }\n").contains("4xx or 5xx"));
        assert!(err("      - bots: { seo: deny }\n").contains("unknown variant"));
        assert!(err("      - bots: { robots: block }\n").contains("unknown field"));
    }

    #[test]
    fn search_engines_are_checked_by_reverse_and_forward_dns() {
        let server = spawn(|name| match name {
            // Genuine: PTR under googlebot.com, and that name resolves back.
            "66.1.0.198.in-addr.arpa" => {
                Reply::Names(vec!["crawl-198-0-1-66.googlebot.com".into()])
            }
            "crawl-198-0-1-66.googlebot.com" => Reply::Ips(vec!["198.0.1.66".parse().unwrap()]),
            // Fake: a PTR somewhere else.
            "67.1.0.198.in-addr.arpa" => Reply::Names(vec!["host.example.net".into()]),
            // Fake: a PTR that looks right but does not resolve back.
            "68.1.0.198.in-addr.arpa" => Reply::Names(vec!["crawl.googlebot.com".into()]),
            "crawl.googlebot.com" => Reply::Ips(vec!["203.0.113.9".parse().unwrap()]),
            // A look-alike domain is not Google's.
            "69.1.0.198.in-addr.arpa" => Reply::Names(vec!["crawl.evilgooglebot.com".into()]),
            // No PTR at all.
            "70.1.0.198.in-addr.arpa" => Reply::NxDomain,
            _ => Reply::ServFail,
        });
        let r = Resolver::Servers {
            servers: vec![server],
            timeout: Duration::from_millis(300),
            ipv6: true,
        };
        let v = |ip: &str| dns_verdict(&r, ip.parse().unwrap(), GOOGLE);
        assert_eq!(v("198.0.1.66"), Verdict::Genuine);
        assert_eq!(v("::ffff:198.0.1.66"), Verdict::Genuine);
        assert_eq!(v("198.0.1.67"), Verdict::Fake);
        assert_eq!(v("198.0.1.68"), Verdict::Fake);
        assert_eq!(v("198.0.1.69"), Verdict::Fake);
        assert_eq!(v("198.0.1.70"), Verdict::Fake);
        // DNS failing is not a verdict against the client.
        assert_eq!(v("198.0.1.71"), Verdict::Unknown);
    }

    #[tokio::test]
    async fn a_fake_search_engine_is_refused_and_remembered() {
        let server = spawn(|name| match name {
            "10.2.0.192.in-addr.arpa" => Reply::Names(vec!["crawl.googlebot.com".into()]),
            "crawl.googlebot.com" => Reply::Ips(vec!["192.0.2.10".parse().unwrap()]),
            "11.2.0.192.in-addr.arpa" => Reply::Names(vec!["dsl.example.net".into()]),
            _ => Reply::NxDomain,
        });
        let resolver = Resolver::Servers {
            servers: vec![server],
            timeout: Duration::from_millis(300),
            ipv6: true,
        };
        let c = chain(
            "bots-verify",
            "      - bots: { search_engines: allow }\n",
            resolver,
        );
        let get = Method::GET;
        let google = ua("Mozilla/5.0 (compatible; Googlebot/2.1; +http://www.google.com/bot.html)");
        for (ip, fake) in [("192.0.2.10", false), ("192.0.2.11", true)] {
            let mut fx = crate::plugin::Effects::default();
            let v = view(ip, &google, &get);
            // First time: the chain stops to check.
            let step = c.run(&v, &mut fx, 0);
            let crate::plugin::Step::Check(i) = step else {
                panic!("expected a check for {ip}")
            };
            let mut header = pingora::http::RequestHeader::build("GET", b"/", None).unwrap();
            header
                .insert_header(header::USER_AGENT, google.get(header::USER_AGENT).unwrap())
                .unwrap();
            let req = CheckRequest {
                req: &header,
                client: ip.parse().ok(),
                scheme: "https",
            };
            let out = c.check(i, &req).await;
            assert_eq!(out.is_err(), fake, "{ip}");
            if fake {
                assert_eq!(out.unwrap_err().blocked_by, Some("bots:fake_search_engine"));
            }
            // Then the answer is remembered: no second check.
            let mut fx = crate::plugin::Effects::default();
            match c.run(&v, &mut fx, 0) {
                crate::plugin::Step::Answer(l) => {
                    assert!(fake && l.blocked_by == Some("bots:fake_search_engine"))
                }
                crate::plugin::Step::Pass => assert!(!fake),
                _ => panic!("checked again for {ip}"),
            }
        }
        // Not checked when search engines are refused anyway.
        let refused = chain(
            "bots-se-block",
            "      - bots: { search_engines: block }\n",
            Resolver::System,
        );
        let mut fx = crate::plugin::Effects::default();
        match refused.run(&view("192.0.2.98", &google, &get), &mut fx, 0) {
            crate::plugin::Step::Answer(l) => assert_eq!(l.blocked_by, Some("bots:search_engines")),
            _ => panic!("expected a refusal without a check"),
        }
        // Not checked at all with verification off.
        let off = chain(
            "bots-noverify",
            "      - bots: { verify_search_engines: false }\n",
            Resolver::System,
        );
        let mut fx = crate::plugin::Effects::default();
        assert!(matches!(
            off.run(&view("192.0.2.99", &google, &get), &mut fx, 0),
            crate::plugin::Step::Pass
        ));
    }
}
