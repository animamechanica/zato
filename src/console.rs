//! Static console and UI kit only. API and event stream responses never enter here.
use crate::server::Runtime;
use axum::{
    Extension, Router,
    http::{HeaderMap, StatusCode, Uri},
    response::{IntoResponse, Response},
    routing::get,
};
use std::net::SocketAddr;

struct Asset {
    url: &'static str,
    mime: &'static str,
    version: &'static str,
    plain: &'static [u8],
    gzip: Option<&'static [u8]>,
}

static ASSETS: &[Asset] = include!(concat!(env!("OUT_DIR"), "/console_assets.rs"));

pub fn pages() -> Router<Runtime> {
    let mut pages = Router::new();
    for file in ASSETS {
        let route = get(
            move |Extension(addr): Extension<SocketAddr>, uri: Uri, headers: HeaderMap| async move {
                file.serve(addr, uri.query(), &headers)
            },
        );
        if file.url == "/ui" {
            pages = pages.route("/ui/", route.clone());
        }
        pages = pages.route(file.url, route);
    }
    pages
}

fn tokens<'a>(headers: &'a HeaderMap, name: &'static str) -> impl Iterator<Item = &'a str> {
    headers
        .get_all(name)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|line| line.split(','))
        .map(str::trim)
}

// Prefer compressed bytes unless the client disallows them or explicitly
// prefers identity. A named coding takes precedence over a wildcard.
fn accepts_gzip(headers: &HeaderMap, available: bool) -> Option<bool> {
    let (mut gzip, mut identity, mut wildcard) = (None, None, None);
    for token in tokens(headers, "accept-encoding") {
        let (coding, quality) = match token.split_once(';') {
            None => (token, 1.0),
            Some((name, param)) => {
                let quality = param
                    .split_once('=')
                    .filter(|(k, _)| k.trim().eq_ignore_ascii_case("q"))
                    .and_then(|(_, v)| v.trim().parse::<f32>().ok())
                    .filter(|q| (0.0..=1.0).contains(q))
                    .unwrap_or(0.0);
                (name.trim(), quality)
            }
        };
        if coding.eq_ignore_ascii_case("gzip") || coding.eq_ignore_ascii_case("x-gzip") {
            gzip = Some(quality);
        } else if coding.eq_ignore_ascii_case("identity") {
            identity = Some(quality);
        } else if coding == "*" {
            wildcard = Some(quality);
        }
    }
    let quality = gzip.or(wildcard).unwrap_or(0.0);
    if available && quality > 0.0 && quality >= identity.unwrap_or(0.0) {
        Some(true)
    } else if identity == Some(0.0) || (identity.is_none() && wildcard == Some(0.0)) {
        None
    } else {
        Some(false)
    }
}

impl Asset {
    fn serve(&self, addr: SocketAddr, query: Option<&str>, headers: &HeaderMap) -> Response {
        let Some(compress) = accepts_gzip(headers, self.gzip.is_some()) else {
            return (
                StatusCode::NOT_ACCEPTABLE,
                [("cache-control", "no-store"), ("vary", "Accept-Encoding")],
            )
                .into_response();
        };
        let html = self.mime.starts_with("text/html");
        let cache = if html {
            "no-store"
        } else if query.and_then(|q| q.strip_prefix("v=")) == Some(self.version) {
            "private, max-age=31536000, immutable"
        } else {
            "private, no-cache"
        };
        let etag = format!("\"{}\"", self.version);
        let fresh = !html
            && tokens(headers, "if-none-match")
                .any(|tag| tag == "*" || tag.strip_prefix("W/").unwrap_or(tag) == etag);
        let policy = format!(
            "default-src 'self'; img-src 'self' data:; media-src 'self' blob:; connect-src 'self' http://{addr}; frame-ancestors 'none'; object-src 'none'; base-uri 'none'; form-action 'none'"
        );
        let mut res = if fresh {
            StatusCode::NOT_MODIFIED.into_response()
        } else if compress {
            ([("content-encoding", "gzip")], self.gzip.unwrap()).into_response()
        } else {
            self.plain.into_response()
        };
        if !html {
            res.headers_mut()
                .insert("etag", format!("W/{etag}").parse().unwrap());
        }
        (
            [
                ("content-type", self.mime),
                ("cache-control", cache),
                ("vary", "Accept-Encoding"),
                ("x-frame-options", "DENY"),
                ("x-content-type-options", "nosniff"),
                ("content-security-policy", policy.as_str()),
            ],
            res,
        )
            .into_response()
    }
}
