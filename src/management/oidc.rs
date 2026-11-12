//! Sign-in through an OpenID Connect provider: the Authorization Code flow with PKCE
//! (RFC 7636), conduit being the relying party.
//!
//! - Discovery and the provider's keys are fetched when first needed and cached for an hour;
//!   the keys again at once (at most every 30 s) when a token names a key the cache lacks,
//!   which is how a key rotation is followed. A provider that cannot be reached leaves local
//!   sign-in working.
//! - A sign-in in progress lives in memory for ten minutes and is bound to the browser that
//!   started it by a cookie whose hash is kept with the state: a callback URL replayed in
//!   another browser is refused (login CSRF).
//! - The ID token is verified with OpenSSL: an asymmetric algorithm only (RS*, PS*, ES*,
//!   EdDSA) and the key from the provider's JWKS, then issuer, audience, authorized party,
//!   expiry, issue time, nonce and `at_hash`. A decoded token alone proves nothing.
//! - The account is bound to issuer + subject, never to a name or e-mail address; the role
//!   comes from the configured claim at every sign-in, and no match means no access.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use base64::Engine;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use bytes::Bytes;
use http::{HeaderName, HeaderValue, Method, Uri, header};
use openssl::bn::BigNum;
use openssl::ec::{EcGroup, EcKey};
use openssl::ecdsa::EcdsaSig;
use openssl::hash::MessageDigest;
use openssl::nid::Nid;
use openssl::pkey::{Id, PKey, Public};
use openssl::rsa::{Padding, Rsa};
use openssl::sign::{RsaPssSaltlen, Verifier};
use serde::Deserialize;
use serde_json::{Map, Value};

use super::crypto;
use super::store::{self, Role};
use crate::config::{OidcClientAuth, OidcSection, oidc_url_ok};
use crate::httpc;

const DISCOVERY_TTL: Duration = Duration::from_secs(3600);
/// A cached discovery document still serves this long when the provider cannot be reached.
const DISCOVERY_STALE: Duration = Duration::from_secs(24 * 3600);
const KEYS_TTL: Duration = Duration::from_secs(3600);
const KEYS_MIN_REFRESH: Duration = Duration::from_secs(30);
const LOGIN_TTL: Duration = Duration::from_secs(600);
const MAX_PENDING: usize = 1024;
const MAX_KEYS: usize = 32;
const MAX_HINTS: usize = 10_000;
/// Clock difference tolerated between conduit and the provider.
const SKEW: i64 = 60;
const HTTP_TIMEOUT: Duration = Duration::from_secs(10);
const MAX_BODY: usize = 256 * 1024;
const ALGORITHMS: &[&str] = &[
    "RS256", "RS384", "RS512", "PS256", "PS384", "PS512", "ES256", "ES384", "ES512", "EdDSA",
];

/// Why a sign-in did not complete. `code` goes to the console, `detail` to the audit log.
#[derive(Debug)]
pub enum Failure {
    /// The sign-in is unknown, expired, used already or was started in another browser.
    Expired(&'static str),
    /// The provider answered with an error (the user cancelled, access was denied, …).
    Denied(String),
    /// No configured claim value matched: no role.
    NoRole(Vec<String>),
    /// The required authentication context (acr/amr) is missing.
    Assurance(String),
    /// The provider could not be reached or answered something unusable.
    Provider(String),
    /// A token failed verification.
    Invalid(String),
}

impl Failure {
    pub fn code(&self) -> &'static str {
        match self {
            Failure::Expired(_) => "expired",
            Failure::Denied(_) => "denied",
            Failure::NoRole(_) => "no_role",
            Failure::Assurance(_) => "assurance",
            Failure::Provider(_) => "provider",
            Failure::Invalid(_) => "invalid",
        }
    }

    pub fn detail(&self) -> String {
        match self {
            Failure::Expired(why) => (*why).to_string(),
            Failure::Denied(e) => format!("the provider refused: {e}"),
            Failure::NoRole(values) => format!(
                "no role matches the claim's values {:?}",
                values.iter().take(20).collect::<Vec<_>>()
            ),
            Failure::Assurance(e) | Failure::Provider(e) | Failure::Invalid(e) => e.clone(),
        }
    }
}

/// The provider's discovery document (the parts conduit uses).
#[derive(Debug, Deserialize)]
struct Meta {
    issuer: String,
    authorization_endpoint: String,
    token_endpoint: String,
    jwks_uri: String,
    #[serde(default)]
    userinfo_endpoint: Option<String>,
    #[serde(default)]
    end_session_endpoint: Option<String>,
    #[serde(default)]
    code_challenge_methods_supported: Option<Vec<String>>,
}

#[derive(Clone)]
struct Key {
    kid: Option<String>,
    alg: Option<String>,
    key: PKey<Public>,
    /// RSA, EC curve name or Ed25519: which algorithms the key can verify.
    kind: KeyKind,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum KeyKind {
    Rsa,
    P256,
    P384,
    P521,
    Ed25519,
}

struct Pending {
    binding_sha256: String,
    nonce: String,
    verifier: String,
    return_to: String,
    created: Instant,
}

/// A sign-in to start: send the browser to `url` with the `binding` cookie.
pub struct Start {
    pub url: String,
    pub binding: String,
}

/// A verified sign-in.
#[derive(Debug)]
pub struct Verified {
    pub issuer: String,
    pub subject: String,
    /// The name the account gets (made unique when stored).
    pub name: String,
    /// `None`: no configured value matched (the caller refuses, see [Failure::NoRole]).
    pub role: Option<Role>,
    /// The role claim's values (for the audit record).
    pub role_values: Vec<String>,
    /// Where the console continues (a path under `/console/`).
    pub return_to: String,
    pub acr: Option<String>,
    pub amr: Vec<String>,
    /// For [Oidc::remember].
    pub id_token: String,
}

pub struct Oidc {
    pub cfg: OidcSection,
    http: httpc::Client,
    meta: Mutex<Option<(Arc<Meta>, Instant)>>,
    keys: Mutex<Option<(Arc<Vec<Key>>, Instant)>>,
    /// One discovery or key fetch at a time.
    fetching: tokio::sync::Mutex<()>,
    pending: Mutex<HashMap<String, Pending>>,
    /// The ID token of each session from this provider, for `id_token_hint` at sign-out
    /// (some providers need it to send the browser back). Memory only and bounded: after a
    /// restart, sign-out asks the provider without a way back.
    hints: Mutex<HashMap<i64, (String, Instant)>>,
}

impl Oidc {
    pub fn new(cfg: OidcSection) -> Oidc {
        let http = httpc::Client::new(cfg.ca_file.as_deref(), HTTP_TIMEOUT, MAX_BODY, 4);
        Oidc {
            cfg,
            http,
            meta: Mutex::new(None),
            keys: Mutex::new(None),
            fetching: tokio::sync::Mutex::new(()),
            pending: Mutex::new(HashMap::new()),
            hints: Mutex::new(HashMap::new()),
        }
    }

    /// The label of the sign-in button.
    pub fn label(&self) -> &str {
        self.cfg.label.as_deref().unwrap_or("single sign-on")
    }

    /// Begin a sign-in: the authorization URL and the browser binding.
    pub async fn start(&self, return_to: &str) -> Result<Start, Failure> {
        let meta = self.meta().await?;
        let state = b64(&crypto::random_bytes::<32>());
        let nonce = b64(&crypto::random_bytes::<32>());
        let verifier = b64(&crypto::random_bytes::<32>());
        let binding = b64(&crypto::random_bytes::<32>());
        let challenge = b64(&openssl::sha::sha256(verifier.as_bytes()));
        let mut scopes = vec!["openid".to_string()];
        for s in &self.cfg.scopes {
            if !scopes.contains(s) {
                scopes.push(s.clone());
            }
        }
        let mut q = vec![
            ("response_type", "code".to_string()),
            ("client_id", self.cfg.client_id.clone()),
            ("redirect_uri", self.cfg.redirect_url.clone()),
            ("scope", scopes.join(" ")),
            ("state", state.clone()),
            ("nonce", nonce.clone()),
            ("code_challenge", challenge),
            ("code_challenge_method", "S256".to_string()),
        ];
        if !self.cfg.require_acr.is_empty() {
            q.push(("acr_values", self.cfg.require_acr.join(" ")));
        }
        let sep = if meta.authorization_endpoint.contains('?') {
            '&'
        } else {
            '?'
        };
        let url = format!("{}{sep}{}", meta.authorization_endpoint, form(&q));
        let now = Instant::now();
        let mut pending = self.pending.lock().unwrap();
        pending.retain(|_, p| now.duration_since(p.created) < LOGIN_TTL);
        if pending.len() >= MAX_PENDING
            && let Some(oldest) = pending
                .iter()
                .min_by_key(|(_, p)| p.created)
                .map(|(k, _)| k.clone())
        {
            pending.remove(&oldest);
        }
        pending.insert(
            crypto::sha256_hex(state.as_bytes()),
            Pending {
                binding_sha256: crypto::sha256_hex(binding.as_bytes()),
                nonce,
                verifier,
                return_to: return_to.to_string(),
                created: now,
            },
        );
        Ok(Start { url, binding })
    }

    /// Complete a sign-in from the callback's query and the browser's binding cookie.
    pub async fn finish(&self, query: &str, binding: Option<&str>) -> Result<Verified, Failure> {
        let param = |name: &str| query_param(query, name);
        let state = param("state").ok_or(Failure::Expired("the callback has no state"))?;
        let p = self
            .pending
            .lock()
            .unwrap()
            .remove(&crypto::sha256_hex(state.as_bytes()))
            .ok_or(Failure::Expired(
                "unknown, used or expired sign-in (state not found)",
            ))?;
        if p.created.elapsed() >= LOGIN_TTL {
            return Err(Failure::Expired("the sign-in took longer than ten minutes"));
        }
        let bound = binding.is_some_and(|b| {
            crypto::ct_eq(
                crypto::sha256_hex(b.as_bytes()).as_bytes(),
                p.binding_sha256.as_bytes(),
            )
        });
        if !bound {
            return Err(Failure::Expired(
                "the sign-in was started in another browser (binding cookie missing or different)",
            ));
        }
        if let Some(e) = param("error") {
            let d = param("error_description").unwrap_or_default();
            return Err(Failure::Denied(
                clip(&format!("{e} {d}"), 300).trim().to_string(),
            ));
        }
        let code = param("code").ok_or(Failure::Invalid("the callback has no code".into()))?;
        let meta = self.meta().await?;
        let tokens = self.redeem(&meta, &code, &p.verifier).await?;
        let id_token = tokens
            .get("id_token")
            .and_then(Value::as_str)
            .ok_or(Failure::Provider("the token answer has no id_token".into()))?;
        let access = tokens.get("access_token").and_then(Value::as_str);
        let mut claims = self.verify(id_token, &p.nonce, access).await?;
        if self.cfg.userinfo {
            let extra = self.userinfo(&meta, access).await?;
            if extra.get("sub") != claims.get("sub") {
                return Err(Failure::Invalid(
                    "userinfo is about another subject than the ID token".into(),
                ));
            }
            for (k, v) in extra {
                claims.entry(k).or_insert(v);
            }
        }
        let acr = claims
            .get("acr")
            .and_then(Value::as_str)
            .map(str::to_string);
        let amr: Vec<String> = claims
            .get("amr")
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(Value::as_str)
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default();
        if !self.cfg.require_acr.is_empty()
            && !acr
                .as_ref()
                .is_some_and(|a| self.cfg.require_acr.contains(a))
        {
            return Err(Failure::Assurance(format!(
                "acr {acr:?} is not one of {:?}",
                self.cfg.require_acr
            )));
        }
        if !self.cfg.require_amr.is_empty() && !amr.iter().any(|m| self.cfg.require_amr.contains(m))
        {
            return Err(Failure::Assurance(format!(
                "amr {amr:?} has none of {:?}",
                self.cfg.require_amr
            )));
        }
        let values = claim_values(&claims, &self.cfg.roles.claim);
        let role = map_role(&values, &self.cfg.roles.admin, &self.cfg.roles.viewer);
        let subject = claims
            .get("sub")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        let name = [
            self.cfg.username_claim.as_str(),
            "preferred_username",
            "email",
        ]
        .iter()
        .find_map(|c| {
            claims
                .get(*c)
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
        })
        .unwrap_or(&subject)
        .to_string();
        Ok(Verified {
            issuer: self.cfg.issuer.clone(),
            subject,
            name,
            role,
            role_values: values,
            return_to: p.return_to,
            acr,
            amr,
            id_token: id_token.to_string(),
        })
    }

    /// Where the browser goes to end its session at the provider too, when configured and
    /// supported. `back` is where the provider sends it afterwards.
    pub async fn logout_url(&self, session: i64, back: &str) -> Option<String> {
        let hint = self.hints.lock().unwrap().remove(&session).map(|(t, _)| t);
        if !self.cfg.provider_logout {
            return None;
        }
        let meta = self.meta().await.ok()?;
        let end = meta.end_session_endpoint.as_ref()?;
        let sep = if end.contains('?') { '&' } else { '?' };
        let mut q = vec![("client_id", self.cfg.client_id.clone())];
        // OpenID Connect RP-Initiated Logout: the way back is honoured with a hint.
        if let Some(h) = hint {
            q.push(("id_token_hint", h));
            q.push(("post_logout_redirect_uri", back.to_string()));
        }
        Some(format!("{end}{sep}{}", form(&q)))
    }

    /// Keep a session's ID token for its sign-out (see `hints`).
    pub fn remember(&self, session: i64, id_token: String) {
        let mut h = self.hints.lock().unwrap();
        let ttl = self.cfg.session_lifetime.0;
        h.retain(|_, (_, at)| at.elapsed() < ttl);
        if h.len() >= MAX_HINTS
            && let Some(oldest) = h.iter().min_by_key(|(_, (_, at))| *at).map(|(k, _)| *k)
        {
            h.remove(&oldest);
        }
        h.insert(session, (id_token, Instant::now()));
    }

    // -----------------------------------------------------------------------------------
    // Provider calls

    async fn get_json(&self, url: &str, bearer: Option<&str>) -> Result<Value, Failure> {
        let uri: Uri = url
            .parse()
            .map_err(|_| Failure::Provider(format!("not a URL: {url}")))?;
        let mut headers = vec![(header::ACCEPT, HeaderValue::from_static("application/json"))];
        if let Some(t) = bearer {
            headers.push((
                header::AUTHORIZATION,
                HeaderValue::from_str(&format!("Bearer {t}"))
                    .map_err(|_| Failure::Provider("unusable access token".into()))?,
            ));
        }
        let r = self
            .http
            .send(Method::GET, &uri, &headers, Bytes::new(), true)
            .await
            .map_err(|e| Failure::Provider(format!("{url}: {e}")))?;
        if r.status != 200 {
            return Err(Failure::Provider(format!("{url} answered {}", r.status)));
        }
        serde_json::from_slice(&r.body)
            .map_err(|e| Failure::Provider(format!("{url} sent invalid JSON: {e}")))
    }

    async fn meta(&self) -> Result<Arc<Meta>, Failure> {
        let cached = self.meta.lock().unwrap().clone();
        if let Some((m, at)) = &cached
            && at.elapsed() < DISCOVERY_TTL
        {
            return Ok(m.clone());
        }
        let _one = self.fetching.lock().await;
        if let Some((m, at)) = self.meta.lock().unwrap().clone()
            && at.elapsed() < DISCOVERY_TTL
        {
            return Ok(m);
        }
        match self.discover().await {
            Ok(m) => {
                let m = Arc::new(m);
                *self.meta.lock().unwrap() = Some((m.clone(), Instant::now()));
                Ok(m)
            }
            Err(e) => match cached {
                Some((m, at)) if at.elapsed() < DISCOVERY_STALE => {
                    log::warn!(
                        "OIDC discovery failed, using the cached document: {}",
                        e.detail()
                    );
                    Ok(m)
                }
                _ => Err(e),
            },
        }
    }

    async fn discover(&self) -> Result<Meta, Failure> {
        let url = format!(
            "{}/.well-known/openid-configuration",
            self.cfg.issuer.trim_end_matches('/')
        );
        let v = self.get_json(&url, None).await?;
        let m: Meta = serde_json::from_value(v)
            .map_err(|e| Failure::Provider(format!("discovery document: {e}")))?;
        // OpenID Connect Discovery 1.0 §4.3: the issuer must be exactly the configured one.
        if m.issuer != self.cfg.issuer {
            return Err(Failure::Provider(format!(
                "discovery names issuer {:?}, configured {:?}",
                m.issuer, self.cfg.issuer
            )));
        }
        for (what, u) in [
            ("authorization_endpoint", Some(&m.authorization_endpoint)),
            ("token_endpoint", Some(&m.token_endpoint)),
            ("jwks_uri", Some(&m.jwks_uri)),
            ("userinfo_endpoint", m.userinfo_endpoint.as_ref()),
            ("end_session_endpoint", m.end_session_endpoint.as_ref()),
        ] {
            if let Some(u) = u
                && !oidc_url_ok(u)
            {
                return Err(Failure::Provider(format!(
                    "{what} {u} is not https:// (http:// only on loopback)"
                )));
            }
        }
        if let Some(methods) = &m.code_challenge_methods_supported
            && !methods.iter().any(|x| x == "S256")
        {
            return Err(Failure::Provider(
                "the provider does not support PKCE S256".into(),
            ));
        }
        Ok(m)
    }

    /// The verification key for a token header, refetching the provider's keys once when
    /// the cache lacks it (a rotation).
    async fn key(&self, kid: Option<&str>, alg: &str) -> Result<Key, Failure> {
        let pick = |keys: &[Key]| -> Option<Key> {
            let fits =
                |k: &&Key| kind_fits(k.kind, alg) && k.alg.as_deref().is_none_or(|a| a == alg);
            match kid {
                Some(kid) => keys
                    .iter()
                    .filter(|k| k.kid.as_deref() == Some(kid))
                    .find(fits)
                    .cloned(),
                // Without a kid, only an unambiguous key is used.
                None => {
                    let mut it = keys.iter().filter(fits);
                    match (it.next(), it.next()) {
                        (Some(k), None) => Some(k.clone()),
                        _ => None,
                    }
                }
            }
        };
        let cached = self.keys.lock().unwrap().clone();
        if let Some((keys, at)) = &cached
            && at.elapsed() < KEYS_TTL
            && let Some(k) = pick(keys)
        {
            return Ok(k);
        }
        let _one = self.fetching.lock().await;
        let cached = self.keys.lock().unwrap().clone();
        if let Some((keys, at)) = &cached {
            if let Some(k) = pick(keys).filter(|_| at.elapsed() < KEYS_TTL) {
                return Ok(k);
            }
            if at.elapsed() < KEYS_MIN_REFRESH {
                return Err(Failure::Invalid(format!(
                    "no {alg} key {kid:?} in the provider's keys (fetched moments ago)"
                )));
            }
        }
        let meta = self.meta().await?;
        let v = self.get_json(&meta.jwks_uri, None).await?;
        let keys: Vec<Key> = v
            .get("keys")
            .and_then(Value::as_array)
            .ok_or(Failure::Provider("the JWKS has no keys".into()))?
            .iter()
            .filter_map(jwk)
            .take(MAX_KEYS)
            .collect();
        let keys = Arc::new(keys);
        *self.keys.lock().unwrap() = Some((keys.clone(), Instant::now()));
        pick(&keys)
            .ok_or_else(|| Failure::Invalid(format!("no {alg} key {kid:?} in the provider's keys")))
    }

    /// Redeem the code at the token endpoint.
    async fn redeem(
        &self,
        meta: &Meta,
        code: &str,
        verifier: &str,
    ) -> Result<Map<String, Value>, Failure> {
        let uri: Uri = meta
            .token_endpoint
            .parse()
            .map_err(|_| Failure::Provider("token_endpoint is not a URL".into()))?;
        let mut fields = vec![
            ("grant_type", "authorization_code".to_string()),
            ("code", code.to_string()),
            ("redirect_uri", self.cfg.redirect_url.clone()),
            ("code_verifier", verifier.to_string()),
        ];
        let mut headers: Vec<(HeaderName, HeaderValue)> = vec![
            (header::ACCEPT, HeaderValue::from_static("application/json")),
            (
                header::CONTENT_TYPE,
                HeaderValue::from_static("application/x-www-form-urlencoded"),
            ),
        ];
        let secret = self.cfg.client_secret.clone().unwrap_or_default();
        match self.cfg.client_auth {
            OidcClientAuth::ClientSecretBasic => {
                // RFC 6749 §2.3.1: both parts form-encoded before Basic.
                let pair = format!("{}:{}", enc(&self.cfg.client_id), enc(&secret));
                headers.push((
                    header::AUTHORIZATION,
                    HeaderValue::from_str(&format!("Basic {}", STANDARD.encode(pair)))
                        .map_err(|_| Failure::Provider("unusable client credentials".into()))?,
                ));
            }
            OidcClientAuth::ClientSecretPost => {
                fields.push(("client_id", self.cfg.client_id.clone()));
                fields.push(("client_secret", secret));
            }
            OidcClientAuth::None => fields.push(("client_id", self.cfg.client_id.clone())),
        }
        let r = self
            .http
            .send(
                Method::POST,
                &uri,
                &headers,
                Bytes::from(form(&fields)),
                true,
            )
            .await
            .map_err(|e| Failure::Provider(format!("token endpoint: {e}")))?;
        let body: Value = serde_json::from_slice(&r.body).unwrap_or(Value::Null);
        if r.status != 200 {
            let e = body.get("error").and_then(Value::as_str).unwrap_or("?");
            let d = body
                .get("error_description")
                .and_then(Value::as_str)
                .unwrap_or("");
            let msg = clip(
                &format!("token endpoint answered {}: {e} {d}", r.status),
                300,
            );
            return Err(if r.status.is_client_error() {
                Failure::Invalid(msg)
            } else {
                Failure::Provider(msg)
            });
        }
        match body {
            Value::Object(m) => Ok(m),
            _ => Err(Failure::Provider(
                "the token answer is not a JSON object".into(),
            )),
        }
    }

    async fn verify(
        &self,
        token: &str,
        nonce: &str,
        access_token: Option<&str>,
    ) -> Result<Map<String, Value>, Failure> {
        let jws = Jws::parse(token).map_err(Failure::Invalid)?;
        let key = self.key(jws.kid.as_deref(), &jws.alg).await?;
        jws.verify(&key.key).map_err(Failure::Invalid)?;
        let claims = jws.claims().map_err(Failure::Invalid)?;
        check_claims(
            &claims,
            &Expect {
                issuer: &self.cfg.issuer,
                client_id: &self.cfg.client_id,
                nonce,
                now: store::now(),
            },
        )
        .map_err(Failure::Invalid)?;
        if let (Some(at), Some(hash)) =
            (access_token, claims.get("at_hash").and_then(Value::as_str))
            && !at_hash_ok(&jws.alg, at, hash)
        {
            return Err(Failure::Invalid(
                "at_hash does not match the access token".into(),
            ));
        }
        Ok(claims)
    }

    async fn userinfo(
        &self,
        meta: &Meta,
        access: Option<&str>,
    ) -> Result<Map<String, Value>, Failure> {
        let url = meta.userinfo_endpoint.as_deref().ok_or(Failure::Provider(
            "userinfo is on but the provider has no userinfo endpoint".into(),
        ))?;
        let token = access.ok_or(Failure::Provider("no access token for userinfo".into()))?;
        match self.get_json(url, Some(token)).await? {
            Value::Object(m) => Ok(m),
            _ => Err(Failure::Provider(
                "userinfo is not a JSON object (signed userinfo is not supported)".into(),
            )),
        }
    }
}

// ---------------------------------------------------------------------------------------
// Tokens

fn b64(bytes: &[u8]) -> String {
    URL_SAFE_NO_PAD.encode(bytes)
}

fn unb64(s: &str) -> Result<Vec<u8>, String> {
    URL_SAFE_NO_PAD
        .decode(s.trim_end_matches('='))
        .map_err(|_| "not base64url".to_string())
}

/// A JWS in compact serialization, parsed but not yet verified.
#[derive(Debug)]
struct Jws<'a> {
    alg: String,
    kid: Option<String>,
    signing_input: &'a str,
    payload: &'a str,
    signature: Vec<u8>,
}

impl<'a> Jws<'a> {
    fn parse(token: &'a str) -> Result<Jws<'a>, String> {
        if token.len() > 64 * 1024 {
            return Err("the ID token is over 64 KiB".into());
        }
        let mut parts = token.split('.');
        let (Some(h), Some(p), Some(s), None) =
            (parts.next(), parts.next(), parts.next(), parts.next())
        else {
            return Err(
                "the ID token is not a compact JWS (an encrypted token is not supported)".into(),
            );
        };
        let header: Map<String, Value> = serde_json::from_slice(&unb64(h)?)
            .map_err(|_| "the token header is not a JSON object".to_string())?;
        let alg = header
            .get("alg")
            .and_then(Value::as_str)
            .ok_or("the token header has no alg")?
            .to_string();
        if !ALGORITHMS.contains(&alg.as_str()) {
            return Err(format!(
                "algorithm {alg} is not accepted (asymmetric signatures only)"
            ));
        }
        if header.contains_key("crit") {
            return Err("critical header extensions are not supported".into());
        }
        Ok(Jws {
            alg,
            kid: header
                .get("kid")
                .and_then(Value::as_str)
                .map(str::to_string),
            signing_input: &token[..h.len() + 1 + p.len()],
            payload: p,
            signature: unb64(s)?,
        })
    }

    fn verify(&self, key: &PKey<Public>) -> Result<(), String> {
        verify_signature(
            &self.alg,
            key,
            self.signing_input.as_bytes(),
            &self.signature,
        )
    }

    fn claims(&self) -> Result<Map<String, Value>, String> {
        serde_json::from_slice(&unb64(self.payload)?)
            .map_err(|_| "the token's claims are not a JSON object".to_string())
    }
}

fn digest(alg: &str) -> MessageDigest {
    match &alg[alg.len() - 3..] {
        "384" => MessageDigest::sha384(),
        "512" => MessageDigest::sha512(),
        _ => MessageDigest::sha256(),
    }
}

fn kind_fits(kind: KeyKind, alg: &str) -> bool {
    match alg {
        "RS256" | "RS384" | "RS512" | "PS256" | "PS384" | "PS512" => kind == KeyKind::Rsa,
        "ES256" => kind == KeyKind::P256,
        "ES384" => kind == KeyKind::P384,
        "ES512" => kind == KeyKind::P521,
        "EdDSA" => kind == KeyKind::Ed25519,
        _ => false,
    }
}

fn verify_signature(alg: &str, key: &PKey<Public>, data: &[u8], sig: &[u8]) -> Result<(), String> {
    let bad = || format!("the {alg} signature does not verify");
    let ok = match alg {
        "EdDSA" => Verifier::new_without_digest(key)
            .and_then(|mut v| v.verify_oneshot(sig, data))
            .map_err(|_| bad())?,
        "ES256" | "ES384" | "ES512" => {
            // JOSE carries r || s; OpenSSL wants DER.
            let n = match alg {
                "ES256" => 32,
                "ES384" => 48,
                _ => 66,
            };
            if sig.len() != 2 * n {
                return Err(bad());
            }
            let r = BigNum::from_slice(&sig[..n]).map_err(|_| bad())?;
            let s = BigNum::from_slice(&sig[n..]).map_err(|_| bad())?;
            let der = EcdsaSig::from_private_components(r, s)
                .and_then(|e| e.to_der())
                .map_err(|_| bad())?;
            let mut v = Verifier::new(digest(alg), key).map_err(|_| bad())?;
            v.update(data).map_err(|_| bad())?;
            v.verify(&der).map_err(|_| bad())?
        }
        _ => {
            let mut v = Verifier::new(digest(alg), key).map_err(|_| bad())?;
            if alg.starts_with("PS") {
                v.set_rsa_padding(Padding::PKCS1_PSS).map_err(|_| bad())?;
                v.set_rsa_mgf1_md(digest(alg)).map_err(|_| bad())?;
                v.set_rsa_pss_saltlen(RsaPssSaltlen::DIGEST_LENGTH)
                    .map_err(|_| bad())?;
            } else {
                v.set_rsa_padding(Padding::PKCS1).map_err(|_| bad())?;
            }
            v.update(data).map_err(|_| bad())?;
            v.verify(sig).map_err(|_| bad())?
        }
    };
    if ok { Ok(()) } else { Err(bad()) }
}

/// A signing key from a JWKS entry; anything unusable (encryption keys, private parts,
/// short RSA moduli, unknown curves) is skipped.
fn jwk(v: &Value) -> Option<Key> {
    let s = |k: &str| v.get(k).and_then(Value::as_str);
    if s("use").is_some_and(|u| u != "sig") {
        return None;
    }
    if v.get("d").is_some() {
        return None;
    }
    let bytes = |k: &str| s(k).and_then(|x| unb64(x).ok());
    let (key, kind) = match s("kty")? {
        "RSA" => {
            let n = BigNum::from_slice(&bytes("n")?).ok()?;
            let e = BigNum::from_slice(&bytes("e")?).ok()?;
            if n.num_bits() < 2048 {
                return None;
            }
            let rsa = Rsa::from_public_components(n, e).ok()?;
            (PKey::from_rsa(rsa).ok()?, KeyKind::Rsa)
        }
        "EC" => {
            let (nid, kind) = match s("crv")? {
                "P-256" => (Nid::X9_62_PRIME256V1, KeyKind::P256),
                "P-384" => (Nid::SECP384R1, KeyKind::P384),
                "P-521" => (Nid::SECP521R1, KeyKind::P521),
                _ => return None,
            };
            let group = EcGroup::from_curve_name(nid).ok()?;
            let x = BigNum::from_slice(&bytes("x")?).ok()?;
            let y = BigNum::from_slice(&bytes("y")?).ok()?;
            let ec = EcKey::from_public_key_affine_coordinates(&group, &x, &y).ok()?;
            ec.check_key().ok()?;
            (PKey::from_ec_key(ec).ok()?, kind)
        }
        "OKP" if s("crv")? == "Ed25519" => (
            PKey::public_key_from_raw_bytes(&bytes("x")?, Id::ED25519).ok()?,
            KeyKind::Ed25519,
        ),
        _ => return None,
    };
    Some(Key {
        kid: s("kid").map(str::to_string),
        alg: s("alg").map(str::to_string),
        key,
        kind,
    })
}

struct Expect<'a> {
    issuer: &'a str,
    client_id: &'a str,
    nonce: &'a str,
    now: i64,
}

/// OpenID Connect Core 1.0 §3.1.3.7.
fn check_claims(c: &Map<String, Value>, e: &Expect) -> Result<(), String> {
    let iss = c.get("iss").and_then(Value::as_str).unwrap_or_default();
    if iss != e.issuer {
        return Err(format!("issuer {iss:?} is not {:?}", e.issuer));
    }
    let auds: Vec<&str> = match c.get("aud") {
        Some(Value::String(a)) => vec![a.as_str()],
        Some(Value::Array(a)) => a.iter().filter_map(Value::as_str).collect(),
        _ => vec![],
    };
    if !auds.contains(&e.client_id) {
        return Err(format!("audience {auds:?} does not include this client"));
    }
    match c.get("azp").and_then(Value::as_str) {
        Some(azp) if azp != e.client_id => {
            return Err(format!("authorized party {azp:?} is not this client"));
        }
        None if auds.len() > 1 => {
            return Err("several audiences and no authorized party".into());
        }
        _ => {}
    }
    let num = |k: &str| c.get(k).and_then(Value::as_i64);
    let exp = num("exp").ok_or("the token has no expiry")?;
    if exp + SKEW <= e.now {
        return Err("the token has expired".into());
    }
    let iat = num("iat").ok_or("the token has no issue time")?;
    if iat > e.now + SKEW {
        return Err("the token was issued in the future (check both clocks)".into());
    }
    if num("nbf").is_some_and(|nbf| nbf > e.now + SKEW) {
        return Err("the token is not valid yet".into());
    }
    let nonce = c.get("nonce").and_then(Value::as_str).unwrap_or_default();
    if !crypto::ct_eq(nonce.as_bytes(), e.nonce.as_bytes()) {
        return Err("the nonce does not match this sign-in".into());
    }
    let sub = c.get("sub").and_then(Value::as_str).unwrap_or_default();
    if sub.is_empty() || sub.len() > 255 {
        return Err("the token has no usable subject".into());
    }
    Ok(())
}

/// `at_hash`: the left half of the access token's hash with the token's digest.
fn at_hash_ok(alg: &str, access_token: &str, at_hash: &str) -> bool {
    let md = if alg == "EdDSA" {
        // RFC 8037 has no hash for Ed25519; OpenID uses SHA-512 for it.
        MessageDigest::sha512()
    } else {
        digest(alg)
    };
    let Ok(h) = openssl::hash::hash(md, access_token.as_bytes()) else {
        return false;
    };
    crypto::ct_eq(b64(&h[..h.len() / 2]).as_bytes(), at_hash.as_bytes())
}

// ---------------------------------------------------------------------------------------
// Claims → role

/// The claim's values as strings: the claim named exactly, else a dotted path into nested
/// objects. Strings, lists of strings and objects (their keys, as in ZITADEL's roles claim)
/// are understood.
pub fn claim_values(claims: &Map<String, Value>, name: &str) -> Vec<String> {
    let v = claims.get(name).or_else(|| {
        let mut parts = name.split('.');
        let first = claims.get(parts.next()?)?;
        parts.try_fold(first, |v, p| v.get(p))
    });
    let mut out: Vec<String> = match v {
        Some(Value::String(s)) => vec![s.clone()],
        Some(Value::Array(a)) => a
            .iter()
            .filter_map(Value::as_str)
            .map(str::to_string)
            .collect(),
        Some(Value::Object(o)) => o.keys().cloned().collect(),
        _ => vec![],
    };
    out.truncate(256);
    out
}

pub fn map_role(values: &[String], admin: &[String], viewer: &[String]) -> Option<Role> {
    if values.iter().any(|v| admin.contains(v)) {
        Some(Role::Admin)
    } else if values.iter().any(|v| viewer.contains(v)) {
        Some(Role::Viewer)
    } else {
        None
    }
}

// ---------------------------------------------------------------------------------------
// URLs

/// Percent-encoding of everything but RFC 3986's unreserved characters.
fn enc(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

fn form(pairs: &[(&str, String)]) -> String {
    pairs
        .iter()
        .map(|(k, v)| format!("{}={}", enc(k), enc(v)))
        .collect::<Vec<_>>()
        .join("&")
}

fn query_param(query: &str, name: &str) -> Option<String> {
    query.split('&').find_map(|kv| {
        let (k, v) = kv.split_once('=').unwrap_or((kv, ""));
        (k == name).then(|| decode(v))
    })
}

fn decode(s: &str) -> String {
    let b = s.as_bytes();
    let hex = |c: u8| (c as char).to_digit(16).map(|d| d as u8);
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'+' => out.push(b' '),
            b'%' => match (
                b.get(i + 1).and_then(|&c| hex(c)),
                b.get(i + 2).and_then(|&c| hex(c)),
            ) {
                (Some(h), Some(l)) => {
                    out.push(h << 4 | l);
                    i += 2;
                }
                _ => out.push(b'%'),
            },
            c => out.push(c),
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn clip(s: &str, max: usize) -> String {
    s.chars().take(max).collect()
}

/// A path under `/console/` to continue at after signing in; anything else is `/console/`.
pub fn safe_return(path: Option<&str>) -> String {
    match path {
        Some(p)
            if p.starts_with("/console/")
                && !p.contains("//")
                && !p.contains('\\')
                && p.len() <= 512
                && p.bytes().all(|b| b.is_ascii_graphic()) =>
        {
            p.to_string()
        }
        _ => "/console/".to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use openssl::ec::EcKey;
    use openssl::pkey::Private;
    use openssl::sign::Signer;
    use serde_json::json;

    fn sign(alg: &str, key: &PKey<Private>, header: &Value, claims: &Value) -> String {
        let h = b64(header.to_string().as_bytes());
        let c = b64(claims.to_string().as_bytes());
        let input = format!("{h}.{c}");
        let sig = match alg {
            "EdDSA" => {
                let mut s = Signer::new_without_digest(key).unwrap();
                s.sign_oneshot_to_vec(input.as_bytes()).unwrap()
            }
            a if a.starts_with("ES") => {
                let mut s = Signer::new(digest(a), key).unwrap();
                s.update(input.as_bytes()).unwrap();
                let der = s.sign_to_vec().unwrap();
                let e = EcdsaSig::from_der(&der).unwrap();
                let n = match a {
                    "ES256" => 32,
                    "ES384" => 48,
                    _ => 66,
                };
                let mut out = e.r().to_vec_padded(n).unwrap();
                out.extend(e.s().to_vec_padded(n).unwrap());
                out
            }
            a => {
                let mut s = Signer::new(digest(a), key).unwrap();
                if a.starts_with("PS") {
                    s.set_rsa_padding(Padding::PKCS1_PSS).unwrap();
                    s.set_rsa_mgf1_md(digest(a)).unwrap();
                    s.set_rsa_pss_saltlen(RsaPssSaltlen::DIGEST_LENGTH).unwrap();
                }
                s.update(input.as_bytes()).unwrap();
                s.sign_to_vec().unwrap()
            }
        };
        format!("{input}.{}", b64(&sig))
    }

    fn public_jwk(alg: &str, key: &PKey<Private>, kid: &str) -> Value {
        if let Ok(rsa) = key.rsa() {
            return json!({ "kty": "RSA", "kid": kid, "use": "sig", "alg": alg,
                "n": b64(&rsa.n().to_vec()), "e": b64(&rsa.e().to_vec()) });
        }
        if let Ok(ec) = key.ec_key() {
            let mut ctx = openssl::bn::BigNumContext::new().unwrap();
            let (mut x, mut y) = (BigNum::new().unwrap(), BigNum::new().unwrap());
            ec.public_key()
                .affine_coordinates(ec.group(), &mut x, &mut y, &mut ctx)
                .unwrap();
            let (crv, n) = match alg {
                "ES256" => ("P-256", 32),
                "ES384" => ("P-384", 48),
                _ => ("P-521", 66),
            };
            return json!({ "kty": "EC", "kid": kid, "crv": crv,
                "x": b64(&x.to_vec_padded(n).unwrap()), "y": b64(&y.to_vec_padded(n).unwrap()) });
        }
        json!({ "kty": "OKP", "kid": kid, "crv": "Ed25519", "x": b64(&key.raw_public_key().unwrap()) })
    }

    fn keypair(alg: &str) -> PKey<Private> {
        match alg {
            "ES256" => PKey::from_ec_key(
                EcKey::generate(&EcGroup::from_curve_name(Nid::X9_62_PRIME256V1).unwrap()).unwrap(),
            )
            .unwrap(),
            "ES384" => PKey::from_ec_key(
                EcKey::generate(&EcGroup::from_curve_name(Nid::SECP384R1).unwrap()).unwrap(),
            )
            .unwrap(),
            "ES512" => PKey::from_ec_key(
                EcKey::generate(&EcGroup::from_curve_name(Nid::SECP521R1).unwrap()).unwrap(),
            )
            .unwrap(),
            "EdDSA" => PKey::generate_ed25519().unwrap(),
            _ => PKey::from_rsa(Rsa::generate(2048).unwrap()).unwrap(),
        }
    }

    fn claims(now: i64) -> Value {
        json!({ "iss": "https://idp.test", "aud": "conduit", "sub": "u-1", "exp": now + 300,
                "iat": now, "nonce": "n-1", "groups": ["ops"] })
    }

    fn expect(now: i64) -> Expect<'static> {
        Expect {
            issuer: "https://idp.test",
            client_id: "conduit",
            nonce: "n-1",
            now,
        }
    }

    #[test]
    fn every_accepted_algorithm_verifies_and_rejects_tampering() {
        let now = 1_800_000_000;
        for alg in [
            "RS256", "RS512", "PS256", "PS384", "ES256", "ES384", "ES512", "EdDSA",
        ] {
            let k = keypair(alg);
            let token = sign(alg, &k, &json!({ "alg": alg, "kid": "k1" }), &claims(now));
            let key = jwk(&public_jwk(alg, &k, "k1")).unwrap_or_else(|| panic!("{alg} jwk"));
            assert!(kind_fits(key.kind, alg), "{alg}");
            let jws = Jws::parse(&token).unwrap();
            jws.verify(&key.key)
                .unwrap_or_else(|e| panic!("{alg}: {e}"));
            check_claims(&jws.claims().unwrap(), &expect(now)).unwrap();
            // Another payload under the same signature.
            let mut parts: Vec<&str> = token.split('.').collect();
            let other = b64(json!({ "sub": "admin" }).to_string().as_bytes());
            parts[1] = &other;
            let forged = parts.join(".");
            assert!(
                Jws::parse(&forged).unwrap().verify(&key.key).is_err(),
                "{alg} forged"
            );
            // A key of the same type that did not sign it.
            let stranger = jwk(&public_jwk(alg, &keypair(alg), "k2")).unwrap();
            assert!(jws.verify(&stranger.key).is_err(), "{alg} other key");
        }
    }

    #[test]
    fn unsigned_symmetric_and_odd_tokens_are_refused() {
        let none = format!("{}.{}.", b64(br#"{"alg":"none"}"#), b64(b"{}"));
        assert!(Jws::parse(&none).unwrap_err().contains("not accepted"));
        let hs = format!("{}.{}.c2ln", b64(br#"{"alg":"HS256"}"#), b64(b"{}"));
        assert!(Jws::parse(&hs).unwrap_err().contains("not accepted"));
        let crit = format!(
            "{}.{}.c2ln",
            b64(br#"{"alg":"RS256","crit":["x"]}"#),
            b64(b"{}")
        );
        assert!(Jws::parse(&crit).is_err());
        assert!(Jws::parse("a.b").is_err());
        assert!(Jws::parse("a.b.c.d.e").is_err());
    }

    #[test]
    fn keys_of_the_wrong_shape_are_skipped() {
        let k = keypair("RS256");
        let mut v = public_jwk("RS256", &k, "k");
        v["use"] = json!("enc");
        assert!(jwk(&v).is_none());
        let small = PKey::from_rsa(Rsa::generate(1024).unwrap()).unwrap();
        assert!(jwk(&public_jwk("RS256", &small, "k")).is_none());
        let mut private = public_jwk("RS256", &k, "k");
        private["d"] = json!("AAAA");
        assert!(jwk(&private).is_none());
        let ec = jwk(&public_jwk("ES256", &keypair("ES256"), "e")).unwrap();
        assert!(!kind_fits(ec.kind, "ES384") && !kind_fits(ec.kind, "RS256"));
    }

    #[test]
    fn claims_are_checked() {
        let now = 1_800_000_000;
        let ok = claims(now);
        let bad = |patch: Value| {
            let mut c = ok.clone();
            for (k, v) in patch.as_object().unwrap() {
                if v.is_null() {
                    c.as_object_mut().unwrap().remove(k);
                } else {
                    c[k] = v.clone();
                }
            }
            check_claims(c.as_object().unwrap(), &expect(now)).unwrap_err()
        };
        assert!(bad(json!({ "iss": "https://evil.test" })).contains("issuer"));
        assert!(bad(json!({ "aud": "other" })).contains("audience"));
        assert!(bad(json!({ "aud": ["conduit", "other"] })).contains("authorized party"));
        assert!(
            bad(json!({ "aud": ["conduit", "other"], "azp": "other" }))
                .contains("authorized party")
        );
        assert!(bad(json!({ "exp": now - 120 })).contains("expired"));
        assert!(bad(json!({ "exp": null })).contains("expiry"));
        assert!(bad(json!({ "iat": now + 600 })).contains("future"));
        assert!(bad(json!({ "nbf": now + 600 })).contains("not valid yet"));
        assert!(bad(json!({ "nonce": "replayed" })).contains("nonce"));
        assert!(bad(json!({ "nonce": null })).contains("nonce"));
        assert!(bad(json!({ "sub": "" })).contains("subject"));
        let mut multi = ok.clone();
        multi["aud"] = json!(["conduit", "other"]);
        multi["azp"] = json!("conduit");
        check_claims(multi.as_object().unwrap(), &expect(now)).unwrap();
        // Within the clock skew.
        let mut late = ok.clone();
        late["exp"] = json!(now - 30);
        check_claims(late.as_object().unwrap(), &expect(now)).unwrap();
    }

    #[test]
    fn at_hash() {
        // OpenID Connect Core A.3 (RS256).
        assert!(at_hash_ok(
            "RS256",
            "jHkWEdUXMU1BwAsC4vtUsZwnNvTIxEl0z9K3vx5KF0Y",
            "77QmUPtjPfzWtF2AnpK9RQ"
        ));
        assert!(!at_hash_ok(
            "RS256",
            "another token",
            "77QmUPtjPfzWtF2AnpK9RQ"
        ));
    }

    #[test]
    fn roles_from_claims() {
        let c = json!({
            "groups": ["staff", "conduit-admins"],
            "urn:zitadel:iam:org:project:roles": { "viewer": { "1": "org" } },
            "realm_access": { "roles": ["conduit-viewer"] },
            "role": "ops",
        });
        let c = c.as_object().unwrap();
        assert_eq!(claim_values(c, "groups"), ["staff", "conduit-admins"]);
        assert_eq!(
            claim_values(c, "urn:zitadel:iam:org:project:roles"),
            ["viewer"]
        );
        assert_eq!(claim_values(c, "realm_access.roles"), ["conduit-viewer"]);
        assert_eq!(claim_values(c, "role"), ["ops"]);
        assert!(claim_values(c, "missing").is_empty());
        let admin = vec!["conduit-admins".to_string()];
        let viewer = vec!["staff".to_string()];
        assert_eq!(
            map_role(&claim_values(c, "groups"), &admin, &viewer),
            Some(Role::Admin)
        );
        assert_eq!(
            map_role(&["staff".into()], &admin, &viewer),
            Some(Role::Viewer)
        );
        assert_eq!(map_role(&["guest".into()], &admin, &viewer), None);
        assert_eq!(map_role(&[], &admin, &viewer), None);
    }

    #[test]
    fn urls() {
        assert_eq!(enc("a b/c?d=é"), "a%20b%2Fc%3Fd%3D%C3%A9");
        assert_eq!(
            form(&[("scope", "openid email".into())]),
            "scope=openid%20email"
        );
        assert_eq!(
            query_param("code=a%2Bb&state=x+y", "code").as_deref(),
            Some("a+b")
        );
        assert_eq!(
            query_param("code=a%2Bb&state=x+y", "state").as_deref(),
            Some("x y")
        );
        assert_eq!(query_param("e=%", "e").as_deref(), Some("%"));
        assert_eq!(query_param("e=%4", "e").as_deref(), Some("%4"));
        assert_eq!(
            safe_return(Some("/console/sites?x=1")),
            "/console/sites?x=1"
        );
        for bad in [
            "https://evil.test/",
            "//evil.test/console/",
            "/console//evil",
            "/consolex",
            "/api/v1/x",
        ] {
            assert_eq!(safe_return(Some(bad)), "/console/", "{bad}");
        }
        assert_eq!(safe_return(None), "/console/");
    }
}
