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

impl Asset {
    fn serve(&self, addr: SocketAddr, query: Option<&str>, headers: &HeaderMap) -> Response {
        let Ok(compress) =
            crate::http::encoding::Preferences::parse(headers).choose(self.gzip.is_some(), false)
        else {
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
        } else if compress.is_some() {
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
