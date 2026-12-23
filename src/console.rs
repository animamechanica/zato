//! Only the explicitly listed assets are available on the operator listener.
use crate::server::Runtime;
use axum::{Router, response::IntoResponse, routing::get};

macro_rules! file {
    ($mime:literal, $path:expr) => {
        get(
            |axum::Extension(addr): axum::Extension<std::net::SocketAddr>| async move {
                asset(addr, $mime, include_bytes!(concat!("../", $path)))
            },
        )
    };
}

pub fn pages() -> Router<Runtime> {
    let mut pages = Router::new();
    macro_rules! catalog {
        ($lang:literal) => {
            pages = pages.route(
                concat!("/ui/locales/", $lang, ".json"),
                file!("application/json", concat!("ui/locales/", $lang, ".json")),
            );
        };
    }
    catalog!("en");
    catalog!("de");
    catalog!("es");
    catalog!("fr");
    catalog!("pt");
    catalog!("ja");
    catalog!("zh");
    pages
        .route(
            "/",
            file!("text/html; charset=utf-8", "extensions/console/index.html"),
        )
        .route(
            "/i18n.js",
            file!(
                "text/javascript; charset=utf-8",
                "extensions/console/i18n.js"
            ),
        )
        .route(
            "/console.js",
            file!(
                "text/javascript; charset=utf-8",
                "extensions/console/console.js"
            ),
        )
        .route(
            "/analytics.js",
            file!(
                "text/javascript; charset=utf-8",
                "extensions/console/analytics.js"
            ),
        )
        .route(
            "/forms.js",
            file!(
                "text/javascript; charset=utf-8",
                "extensions/console/forms.js"
            ),
        )
        .route(
            "/app-forms.js",
            file!(
                "text/javascript; charset=utf-8",
                "extensions/console/app-forms.js"
            ),
        )
        .route(
            "/console.css",
            file!("text/css; charset=utf-8", "extensions/console/console.css"),
        )
        .route("/ui/brand.svg", file!("image/svg+xml", "ui/brand.svg"))
        .route("/ui", file!("text/html; charset=utf-8", "ui/index.html"))
        .route("/ui/", file!("text/html; charset=utf-8", "ui/index.html"))
        .route(
            "/ui/controls.js",
            file!("text/javascript; charset=utf-8", "ui/controls.js"),
        )
        .route(
            "/ui/kit.js",
            file!("text/javascript; charset=utf-8", "ui/kit.js"),
        )
        .route(
            "/ui/app.css",
            file!("text/css; charset=utf-8", "ui/app.css"),
        )
        .route(
            "/ui/fonts.css",
            file!("text/css; charset=utf-8", "ui/fonts.css"),
        )
        .route(
            "/ui/fonts/manrope-OFL.txt",
            file!("text/plain; charset=utf-8", "ui/fonts/manrope-OFL.txt"),
        )
        .route(
            "/ui/fonts/nunito-OFL.txt",
            file!("text/plain; charset=utf-8", "ui/fonts/nunito-OFL.txt"),
        )
        .route(
            "/ui/lib/assets/fonts/manrope-cyrillic-ext.woff2",
            file!(
                "font/woff2",
                "ui/lib/assets/fonts/manrope-cyrillic-ext.woff2"
            ),
        )
        .route(
            "/ui/lib/assets/fonts/manrope-cyrillic.woff2",
            file!("font/woff2", "ui/lib/assets/fonts/manrope-cyrillic.woff2"),
        )
        .route(
            "/ui/lib/assets/fonts/manrope-latin-ext.woff2",
            file!("font/woff2", "ui/lib/assets/fonts/manrope-latin-ext.woff2"),
        )
        .route(
            "/ui/lib/assets/fonts/manrope-latin.woff2",
            file!("font/woff2", "ui/lib/assets/fonts/manrope-latin.woff2"),
        )
        .route(
            "/ui/lib/assets/fonts/nunito-cyrillic-ext.woff2",
            file!(
                "font/woff2",
                "ui/lib/assets/fonts/nunito-cyrillic-ext.woff2"
            ),
        )
        .route(
            "/ui/lib/assets/fonts/nunito-cyrillic.woff2",
            file!("font/woff2", "ui/lib/assets/fonts/nunito-cyrillic.woff2"),
        )
        .route(
            "/ui/lib/assets/fonts/nunito-latin-ext.woff2",
            file!("font/woff2", "ui/lib/assets/fonts/nunito-latin-ext.woff2"),
        )
        .route(
            "/ui/lib/assets/fonts/nunito-latin.woff2",
            file!("font/woff2", "ui/lib/assets/fonts/nunito-latin.woff2"),
        )
}

fn asset(addr: std::net::SocketAddr, mime: &'static str, text: &'static [u8]) -> impl IntoResponse {
    let policy = format!(
        "default-src 'self'; img-src 'self' data:; media-src 'self' blob:; connect-src 'self' http://{addr}; frame-ancestors 'none'; object-src 'none'; base-uri 'none'; form-action 'none'"
    );
    (
        [
            ("content-type", mime),
            ("cache-control", "no-store"),
            ("x-frame-options", "DENY"),
            ("x-content-type-options", "nosniff"),
            ("content-security-policy", policy.as_str()),
        ],
        text,
    )
        .into_response()
}
