//! Embed only public console assets. Process dependencies before their
//! parents so changing a font, stylesheet or locale also updates its links.
use flate2::{Compression, write::GzEncoder};
use hmac_sha256::Hash;
use std::{env, fs, io::Write, path::PathBuf};

fn main() {
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    let mut manifest = String::from("&[\n");
    let mut versions: Vec<(String, String)> = Vec::new();
    let mut add = |path: &str| {
        println!("cargo:rerun-if-changed={path}");
        let url = match path {
            "extensions/console/index.html" => "/".to_owned(),
            "ui/index.html" => "/ui".to_owned(),
            _ => format!(
                "/{}",
                path.strip_prefix("extensions/console/").unwrap_or(path)
            ),
        };
        let ext = path.rsplit_once('.').unwrap().1;
        let mime = match ext {
            "js" => "text/javascript; charset=utf-8",
            "html" => "text/html; charset=utf-8",
            "css" => "text/css; charset=utf-8",
            "txt" => "text/plain; charset=utf-8",
            "json" => "application/json",
            "svg" => "image/svg+xml",
            "woff2" => "font/woff2",
            _ => panic!("unknown console asset {path}"),
        };
        let data = if ext == "woff2" {
            fs::read(path).unwrap()
        } else {
            let mut text = fs::read_to_string(path).unwrap();
            if matches!(ext, "html" | "css") || url == "/i18n.js" {
                for (target, version) in &versions {
                    if ext == "css" {
                        if let Some(name) = target.strip_prefix("/ui/") {
                            text = text
                                .replace(&format!("./{name}"), &format!("./{name}?v={version}"));
                        }
                    } else {
                        let quote = if ext == "html" { '"' } else { '\'' };
                        text = text.replace(
                            &format!("{quote}{target}{quote}"),
                            &format!("{quote}{target}?v={version}{quote}"),
                        );
                    }
                }
            }
            text.into_bytes()
        };
        let version: String = Hash::hash(&data)[..12]
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        let file = format!("asset-{version}");
        fs::write(out.join(&file), &data).unwrap();
        let gzip = if ext == "woff2" {
            "None".to_owned()
        } else {
            let mut encoder = GzEncoder::new(Vec::new(), Compression::best());
            encoder.write_all(&data).unwrap();
            fs::write(out.join(format!("{file}.gz")), encoder.finish().unwrap()).unwrap();
            format!("Some(include_bytes!(\"{file}.gz\"))")
        };
        manifest.push_str(&format!(
            "Asset {{ url: {url:?}, mime: {mime:?}, version: {version:?}, plain: include_bytes!({file:?}), gzip: {gzip} }},\n"
        ));
        if ext != "html" {
            versions.push((url, version));
        }
    };

    for family in ["manrope", "nunito"] {
        add(&format!("ui/fonts/{family}-OFL.txt"));
        for subset in ["cyrillic-ext", "cyrillic", "latin-ext", "latin"] {
            add(&format!("ui/lib/assets/fonts/{family}-{subset}.woff2"));
        }
    }
    for lang in ["en", "de", "es", "fr", "pt", "ja", "zh"] {
        add(&format!("ui/locales/{lang}.json"));
    }
    for path in [
        "ui/brand.svg",
        "ui/fonts.css",
        "ui/app.css",
        "ui/controls.js",
        "ui/route-graph.js",
        "ui/route-graph.css",
        "ui/kit.js",
        "extensions/console/console.css",
        "extensions/console/i18n.js",
        "extensions/console/console.js",
        "extensions/console/map.js",
        "extensions/console/analytics.js",
        "extensions/console/network.js",
        "extensions/console/forms.js",
        "extensions/console/app-forms.js",
        "ui/index.html",
        "extensions/console/index.html",
    ] {
        add(path);
    }
    manifest.push_str("]\n");
    fs::write(out.join("console_assets.rs"), manifest).unwrap();
}
