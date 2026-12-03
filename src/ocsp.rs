//! OCSP stapling (`tls.ocsp_stapling`): for every certificate that names an OCSP responder,
//! conduit asks the responder for the certificate's status, checks the answer (signed for
//! the issuer, about this certificate, in date) and sends it in the TLS handshake to clients
//! that ask (`status_request`), so they need not ask the CA themselves.
//!
//! Answers are fetched shortly after start and refreshed halfway through their validity (at
//! least an hour before they expire); a failed refresh keeps the answer it has until that one
//! expires. Certificates without a responder (Let's Encrypt's since 2025) are left alone.

use std::collections::HashMap;
use std::sync::{Arc, LazyLock, RwLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use async_trait::async_trait;
use bytes::Bytes;
use foreign_types::ForeignTypeRef;
use http::{HeaderValue, Method, Uri, header};
use log::{debug, info, warn};
use openssl::asn1::{Asn1GeneralizedTimeRef, Asn1Time, Asn1TimeRef};
use openssl::hash::MessageDigest;
use openssl::ocsp::{
    OcspCertId, OcspCertStatus, OcspFlag, OcspRequest, OcspResponse, OcspResponseStatus,
};
use openssl::ssl::SslContextBuilder;
use openssl::stack::Stack;
use openssl::x509::store::X509StoreBuilder;
use openssl::x509::verify::X509VerifyFlags;
use openssl::x509::{X509, X509Ref};
use pingora::server::ShutdownWatch;
use pingora::services::background::BackgroundService;

use crate::httpc;
use crate::metrics;
use crate::proxy::Shared;

const FIRST: Duration = Duration::from_secs(2);
const CHECK_EVERY: Duration = Duration::from_secs(300);
const TIMEOUT: Duration = Duration::from_secs(10);
/// Clock skew allowed on the answer's times.
const SKEW: u32 = 300;

/// A checked answer for one certificate.
#[derive(Clone, Debug)]
struct Staple {
    der: Arc<Vec<u8>>,
    /// When to ask again, and when the answer stops being usable (Unix seconds).
    refresh_at: u64,
    expires: u64,
}

/// Answers by the SHA-256 of the certificate they are about.
static STAPLES: LazyLock<RwLock<HashMap<Vec<u8>, Staple>>> = LazyLock::new(Default::default);

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

fn fingerprint(cert: &X509Ref) -> Option<Vec<u8>> {
    cert.digest(MessageDigest::sha256())
        .ok()
        .map(|d| d.to_vec())
}

fn unix(t: &Asn1GeneralizedTimeRef) -> Option<u64> {
    // SAFETY: an ASN1_GENERALIZEDTIME is an ASN1_TIME (both ASN1_STRING), which
    // ASN1_TIME_diff reads in either form.
    let t = unsafe { Asn1TimeRef::from_ptr(t.as_ptr().cast()) };
    let d = Asn1Time::from_unix(0).ok()?.diff(t).ok()?;
    u64::try_from(i64::from(d.days) * 86_400 + i64::from(d.secs)).ok()
}

/// Send the stapled answer, when there is one for the certificate this handshake uses.
pub fn attach(ctx: &mut SslContextBuilder) {
    let _ = ctx.set_status_callback(|ssl| {
        let Some(fp) = ssl.certificate().and_then(fingerprint) else {
            return Ok(false);
        };
        let staple = STAPLES
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .get(&fp)
            .filter(|s| s.expires > now())
            .map(|s| s.der.clone());
        match staple {
            Some(der) => {
                ssl.set_ocsp_status(&der)?;
                metrics::OCSP_STAPLED.inc();
                Ok(true)
            }
            None => Ok(false),
        }
    });
}

/// Ask `leaf`'s responder about it and check the answer. Returns the answer and whether it
/// says revoked.
async fn fetch(
    client: &httpc::Client,
    leaf: &X509,
    issuer: &X509,
) -> Result<(Staple, bool), String> {
    let url = leaf
        .ocsp_responders()
        .map_err(|e| e.to_string())?
        .iter()
        .next()
        .map(|s| s.to_string())
        .ok_or("no OCSP responder")?;
    let uri: Uri = url.parse().map_err(|e| format!("responder {url}: {e}"))?;
    let id = || OcspCertId::from_cert(MessageDigest::sha1(), leaf, issuer);
    let mut req = OcspRequest::new().map_err(|e| e.to_string())?;
    req.add_id(id().map_err(|e| e.to_string())?)
        .map_err(|e| e.to_string())?;
    let body = req.to_der().map_err(|e| e.to_string())?;
    let headers = [
        (
            header::CONTENT_TYPE,
            HeaderValue::from_static("application/ocsp-request"),
        ),
        (
            header::USER_AGENT,
            HeaderValue::from_static(concat!("conduit/", env!("CARGO_PKG_VERSION"))),
        ),
    ];
    let reply = client
        .send(Method::POST, &uri, &headers, Bytes::from(body), false)
        .await
        .map_err(|e| format!("{url}: {e}"))?;
    if !reply.status.is_success() {
        return Err(format!("{url}: HTTP {}", reply.status.as_u16()));
    }
    let resp = OcspResponse::from_der(&reply.body).map_err(|e| format!("{url}: {e}"))?;
    if resp.status() != OcspResponseStatus::SUCCESSFUL {
        return Err(format!(
            "{url}: responder status {}",
            resp.status().as_raw()
        ));
    }
    let basic = resp.basic().map_err(|e| e.to_string())?;
    // Signed by the issuer, or by a responder certificate the issuer delegated to.
    let mut store = X509StoreBuilder::new().map_err(|e| e.to_string())?;
    store.add_cert(issuer.clone()).map_err(|e| e.to_string())?;
    store
        .set_flags(X509VerifyFlags::PARTIAL_CHAIN)
        .map_err(|e| e.to_string())?;
    let store = store.build();
    let mut certs = Stack::new().map_err(|e| e.to_string())?;
    certs.push(issuer.clone()).map_err(|e| e.to_string())?;
    basic
        .verify(&certs, &store, OcspFlag::empty())
        .map_err(|e| format!("{url}: answer not signed for the issuer: {e}"))?;
    let id = id().map_err(|e| e.to_string())?;
    let status = basic
        .find_status(&id)
        .ok_or_else(|| format!("{url}: answer is not about this certificate"))?;
    status
        .check_validity(SKEW, None)
        .map_err(|e| format!("{url}: answer out of date: {e}"))?;
    let this = unix(status.this_update).unwrap_or_else(now);
    // No nextUpdate: the responder always has newer information; ask hourly.
    let next = status.next_update().and_then(unix).unwrap_or(this + 3600);
    let refresh_at = (this + (next.saturating_sub(this)) / 2).min(next.saturating_sub(3600));
    let revoked = status.status == OcspCertStatus::REVOKED;
    Ok((
        Staple {
            der: Arc::new(reply.body.to_vec()),
            refresh_at: refresh_at.max(now() + 60),
            expires: next,
        },
        revoked,
    ))
}

/// Keeps the answers of the current certificates fresh.
pub struct Service {
    shared: Arc<Shared>,
}

impl Service {
    pub fn new(shared: Arc<Shared>) -> Service {
        Service { shared }
    }

    async fn round(&self, client: &httpc::Client) {
        let certs: Vec<(String, X509, Option<X509>)> = self
            .shared
            .certs
            .load()
            .all()
            .map(|c| {
                (
                    c.name.clone(),
                    c.leaf().to_owned(),
                    c.issuer_cert().map(|i| i.to_owned()),
                )
            })
            .collect();
        let mut keep = Vec::new();
        for (name, leaf, issuer) in certs {
            let Some(fp) = fingerprint(&leaf) else {
                continue;
            };
            let has_responder = leaf.ocsp_responders().is_ok_and(|r| !r.is_empty());
            if !has_responder {
                continue;
            }
            keep.push(fp.clone());
            let held = STAPLES
                .read()
                .unwrap_or_else(|e| e.into_inner())
                .get(&fp)
                .cloned();
            if held.as_ref().is_some_and(|s| s.refresh_at > now()) {
                continue;
            }
            let Some(issuer) = issuer else {
                debug!("OCSP: certificate {name:?} has no issuer in its chain");
                continue;
            };
            match fetch(client, &leaf, &issuer).await {
                Ok((staple, revoked)) => {
                    metrics::OCSP_FETCHES.with_label_values(&["ok"]).inc();
                    if revoked {
                        warn!("OCSP: certificate {name:?} is REVOKED according to its CA");
                    } else if held.is_none() {
                        info!("OCSP: stapling an answer for certificate {name:?}");
                    }
                    STAPLES
                        .write()
                        .unwrap_or_else(|e| e.into_inner())
                        .insert(fp, staple);
                }
                Err(e) => {
                    metrics::OCSP_FETCHES.with_label_values(&["failed"]).inc();
                    let still = held.as_ref().is_some_and(|s| s.expires > now());
                    warn!(
                        "OCSP: certificate {name:?}: {e}; {}",
                        if still {
                            "the answer held is used until it expires"
                        } else {
                            "no answer stapled"
                        }
                    );
                }
            }
        }
        let mut staples = STAPLES.write().unwrap_or_else(|e| e.into_inner());
        staples.retain(|fp, s| keep.contains(fp) && s.expires > now());
        metrics::OCSP_STAPLES.set(staples.len() as i64);
    }
}

#[async_trait]
impl BackgroundService for Service {
    async fn start(&self, mut shutdown: ShutdownWatch) {
        let client = httpc::Client::new(None, TIMEOUT, 64 << 10, 0);
        let mut tick = tokio::time::interval_at(tokio::time::Instant::now() + FIRST, CHECK_EVERY);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tokio::select! {
                _ = shutdown.changed() => return,
                _ = tick.tick() => {
                    if self.shared.runtime.load().ocsp_stapling {
                        self.round(&client).await;
                    } else {
                        STAPLES.write().unwrap_or_else(|e| e.into_inner()).clear();
                        metrics::OCSP_STAPLES.set(0);
                    }
                }
            }
        }
    }
}
