//! The web console's embedded assets (feature `console`), served under `/console/` on the
//! admin listener when `admin.management.console` is on. Every response carries a strict
//! Content-Security-Policy: the console loads only its own scripts, styles and fonts and
//! talks only to this listener.

use http::{Response, StatusCode, header};

/// One embedded file of `console/dist`.
pub struct Asset {
    /// Path under `/console/`.
    pub path: &'static str,
    pub content_type: &'static str,
    pub body: &'static [u8],
    /// The same body gzip-compressed, when the build made one.
    pub gzip: Option<&'static [u8]>,
}

include!(concat!(env!("OUT_DIR"), "/console_assets.rs"));

pub const PREFIX: &str = "/console/";

const CSP: &str = "default-src 'none'; script-src 'self'; style-src 'self'; img-src 'self' data:; \
                   font-src 'self'; connect-src 'self'; base-uri 'none'; form-action 'self'; \
                   frame-ancestors 'none'";

fn find(path: &str) -> Option<&'static Asset> {
    ASSETS.iter().find(|a| a.path == path)
}

/// The response for a GET or HEAD of `path` (which starts with `/console`), or `None` for
/// a path that names no asset (a 404).
pub fn serve(path: &str, accept_encoding: Option<&str>) -> Option<Response<Vec<u8>>> {
    let rel = path.strip_prefix(PREFIX).unwrap_or("");
    // Client-side routes (`/console/sites`, no file extension) all load the app.
    let last = rel.rsplit('/').next().unwrap_or("");
    let asset = if rel.is_empty() || !last.contains('.') {
        find("index.html")?
    } else {
        find(rel)?
    };
    let (name, content_type, body, gz) = (asset.path, asset.content_type, asset.body, asset.gzip);
    let gzip_ok = accept_encoding.is_some_and(|a| {
        a.split(',').any(|e| {
            let mut parts = e.trim().split(';');
            parts.next() == Some("gzip") && !parts.any(|q| q.trim() == "q=0")
        })
    });
    let cache = if name == "index.html" {
        "no-store"
    } else if name.starts_with("assets/") {
        // Vite names these by content hash.
        "public, max-age=31536000, immutable"
    } else {
        "public, max-age=3600"
    };
    let (body, encoded) = match gz {
        Some(z) if gzip_ok => (z, true),
        _ => (body, false),
    };
    let mut b = Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, content_type)
        .header(header::CONTENT_LENGTH, body.len())
        .header(header::CACHE_CONTROL, cache)
        .header(header::CONTENT_SECURITY_POLICY, CSP)
        .header(header::X_CONTENT_TYPE_OPTIONS, "nosniff")
        .header(header::REFERRER_POLICY, "no-referrer")
        .header(header::X_FRAME_OPTIONS, "DENY")
        .header("cross-origin-opener-policy", "same-origin")
        .header("cross-origin-resource-policy", "same-origin")
        .header(
            "permissions-policy",
            "camera=(), microphone=(), geolocation=(), payment=(), usb=()",
        );
    if gz.is_some() {
        b = b.header(header::VARY, "Accept-Encoding");
    }
    if encoded {
        b = b.header(header::CONTENT_ENCODING, "gzip");
    }
    Some(b.body(body.to_vec()).expect("valid response"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn index_for_routes_and_hashed_assets_cached() {
        let r = serve("/console/", None).unwrap();
        assert_eq!(r.headers()[header::CACHE_CONTROL], "no-store");
        assert!(
            r.headers()[header::CONTENT_SECURITY_POLICY]
                .to_str()
                .unwrap()
                .contains("script-src 'self'")
        );
        let r = serve("/console/sites/web", None).unwrap();
        assert!(
            r.headers()[header::CONTENT_TYPE]
                .to_str()
                .unwrap()
                .starts_with("text/html")
        );
        assert!(serve("/console/nope.js", None).is_none());
        let asset = ASSETS
            .iter()
            .find(|a| a.path.starts_with("assets/") && a.path.ends_with(".js"))
            .unwrap();
        let r = serve(&format!("/console/{}", asset.path), Some("br, gzip")).unwrap();
        assert!(
            r.headers()[header::CACHE_CONTROL]
                .to_str()
                .unwrap()
                .contains("immutable")
        );
        if asset.gzip.is_some() {
            assert_eq!(r.headers()[header::CONTENT_ENCODING], "gzip");
            let plain = serve(&format!("/console/{}", asset.path), Some("gzip;q=0")).unwrap();
            assert!(plain.headers().get(header::CONTENT_ENCODING).is_none());
        }
    }

    #[test]
    fn no_source_maps_or_dotfiles() {
        assert!(
            ASSETS
                .iter()
                .all(|a| !a.path.ends_with(".map") && !a.path.contains("/."))
        );
    }
}
