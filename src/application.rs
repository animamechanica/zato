//! Untrusted display labels for analytics only. Never retain a raw User-Agent.
use crate::http::single;
use axum::http::HeaderMap;

pub fn label(headers: &HeaderMap) -> String {
    let get = |name| single(headers, name).ok().flatten();
    get("x-zato-app")
        .and_then(title)
        .or_else(|| get("x-title").and_then(title))
        .or_else(|| get("user-agent").and_then(product).map(str::to_owned))
        .unwrap_or_else(|| "unknown".into())
}

fn title(raw: &str) -> Option<String> {
    let raw = raw.trim();
    if raw.len() > 64 || !raw.as_bytes().first()?.is_ascii_alphabetic() {
        return None;
    }
    let version = |s: &str| {
        let v = s.strip_prefix('v').unwrap_or(s);
        v.starts_with(|c: char| c.is_ascii_digit())
            && v.bytes().all(|c| c.is_ascii_digit() || c == b'.')
    };
    let lower = raw.to_ascii_lowercase();
    let name = match lower.rsplit_once([' ', '/']) {
        Some((name, suffix)) if version(suffix) => name,
        _ => &lower,
    };
    if name.len() > 48
        || !name
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b" ._-".contains(&c))
        || ["zk_", "zs_", "op_", "sk-", "bearer "]
            .iter()
            .any(|p| name.starts_with(p))
        || name.split([' ', '-', '_', '.']).any(|s| s.len() > 24)
    {
        return None;
    }
    Some(name.split_ascii_whitespace().collect::<Vec<_>>().join("-"))
}

fn product(agent: &str) -> Option<&'static str> {
    // Match known products only. Browsers and shared SDKs say nothing
    // about which application is using them.
    let first = agent.split_ascii_whitespace().next()?.split('/').next()?;
    if first.len() > 32 {
        return None;
    }
    Some(match first.to_ascii_lowercase().as_str() {
        "iris" => "iris",
        "marginalia" => "marginalia",
        "open-webui" | "openwebui" => "open-webui",
        "librechat" => "librechat",
        "chatbox" => "chatbox",
        "claude-code" | "claude-cli" => "claude-code",
        "codex" | "codex_cli_rs" | "codex-cli" => "codex",
        "aider" => "aider",
        "cline" => "cline",
        "continue" => "continue",
        "opencode" => "opencode",
        "curl" => "curl",
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn use_single_valid_titles_before_recognized_agents() {
        let mut h = HeaderMap::new();
        assert_eq!(label(&h), "unknown");
        h.insert("user-agent", "Mozilla/5.0 (curl/1.2)".parse().unwrap());
        assert_eq!(label(&h), "unknown");
        h.insert(
            "user-agent",
            "Codex_CLI_RS/1.2.3 (OS detail)".parse().unwrap(),
        );
        assert_eq!(label(&h), "codex");
        h.insert("x-title", "Open  WebUI v0.5".parse().unwrap());
        assert_eq!(label(&h), "open-webui");
        h.insert("x-zato-app", "Notes/1.2".parse().unwrap());
        assert_eq!(label(&h), "notes");
        h.append("x-zato-app", "other".parse().unwrap());
        assert_eq!(label(&h), "open-webui");
        for bad in [
            "",
            "https://private.test",
            "somebody@example.test",
            "zk_example",
            "zs_example",
            "sk-example",
            "op_example",
            "Bearer value",
            "a".repeat(65).as_str(),
        ] {
            h.insert("x-title", bad.parse().unwrap());
            assert_eq!(label(&h), "codex");
        }
    }
}
