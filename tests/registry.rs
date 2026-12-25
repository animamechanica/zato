use std::{fs, path::Path, process::Command};
use zato::registry::Bundle;

const EXAMPLE: &str = "docs/ZATO/examples";

#[test]
fn validate_is_offline_and_explicit_about_fixtures() {
    let run = |flags: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_zato"))
            .args(["validate", EXAMPLE])
            .args(flags)
            .output()
            .unwrap()
    };
    let default = run(&[]);
    assert!(!default.status.success());
    assert!(String::from_utf8_lossy(&default.stderr).contains("fixture registry forbidden"));
    let checked = run(&["--allow-fixtures"]);
    assert!(checked.status.success());
    let summary: serde_json::Value = serde_json::from_slice(&checked.stdout).unwrap();
    assert_eq!(summary["apps"], 11);
    assert_eq!(summary["offerings"], 16);
    let r = Bundle::load(Path::new(EXAMPLE), true).unwrap();
    assert_eq!(summary["digest"], r.digest);
    assert!(r.check_reports(Path::new(EXAMPLE)).is_err());
}

#[test]
fn reject_invalid_bundles_before_publication() {
    let root = std::env::temp_dir().join(format!("zato-{}", uuid::Uuid::new_v4()));
    fs::create_dir_all(root.join("apps")).unwrap();
    for file in ["registry.yaml", "routes.yaml"] {
        fs::copy(Path::new(EXAMPLE).join(file), root.join(file)).unwrap();
    }
    for entry in fs::read_dir(Path::new(EXAMPLE).join("apps")).unwrap() {
        let f = entry.unwrap();
        fs::copy(f.path(), root.join("apps").join(f.file_name())).unwrap();
    }
    for (file, from, to, reason) in [
        (
            "registry.yaml",
            "fixture_only: true",
            "fixture_only: false\nfixture_only: true",
            "duplicate key",
        ),
        (
            "routes.yaml",
            "/v1/responses",
            "/v1/chat/completions",
            "duplicate public route",
        ),
        (
            "routes.yaml",
            "/v1/responses",
            "/api/v1/admin/keys",
            "reserved",
        ),
        (
            "registry.yaml",
            "provider: home",
            "provider: missing",
            "unknown provider",
        ),
        (
            "registry.yaml",
            "app: ollama-direct",
            "app: missing",
            "unknown provider/app",
        ),
        (
            "registry.yaml",
            "chat/default: demo/chat-small@r1-q4",
            "chat/default: stt/default",
            "alias",
        ),
        (
            "registry.yaml",
            "domains: {}",
            "domains: {temperature: {min: 10, max: 1}}",
            "parameter domain",
        ),
        (
            "registry.yaml",
            "https://host-a.zato.example",
            "https://secret@a.example",
            "without userinfo",
        ),
        (
            "apps/ollama.app.yaml",
            "/v1/chat/completions",
            "/../admin",
            "schema mismatch",
        ),
        (
            "apps/ollama.app.yaml",
            "response: json-or-sse",
            "response: binary",
            "transport mismatch",
        ),
    ] {
        let path = root.join(file);
        let before = fs::read_to_string(&path).unwrap();
        assert!(before.contains(from), "{file}: {from}");
        fs::write(&path, before.replacen(from, to, 1)).unwrap();
        let err = Bundle::load(&root, true).err().unwrap();
        assert!(err.contains(reason), "{file}: {err}");
        assert!(!err.contains("secret"));
        fs::write(path, before).unwrap();
    }
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn indexed_dispatch_matches_full_preview_and_shared_capacity() {
    use zato::{
        registry::Registry,
        selection::{Observations, Policy, Request, dispatch, select},
    };
    let bundle = Bundle::load(Path::new(EXAMPLE), true).unwrap();
    // Live data has dynamic health. Keep the fixture's models, profiles and order.
    let mut document = bundle.document["registry.yaml"].clone();
    document["fixture_only"] = false.into();
    let r: Registry = serde_json::from_value(document).unwrap();
    let mut observations = Observations::default();
    for d in &r.deployments {
        observations.states.insert(d.id.clone(), "ready".into());
    }
    let mut successes = 0;
    for d in &r.deployments {
        for o in &d.offerings {
            assert_eq!(r.offer(&o.id).unwrap().0.id, d.id);
            assert_eq!(bundle.route(o).unwrap().profile, o.profile);
            let policy = Policy {
                gateway: false,
                operations: vec![o.operation.clone()],
                models: vec![o.model.clone()],
                providers: r.providers.iter().map(|p| p.id.clone()).collect(),
                private_only: false,
                allow_fallbacks: true,
                max_inflight: 8,
            };
            let mut q = Request {
                model: o.model.clone(),
                operation: o.operation.clone(),
                profile: o.profile.clone(),
                ..Default::default()
            };
            q.controls.allow_fallbacks = true;
            q.controls.order = policy.providers.iter().rev().cloned().collect();
            for closed in [false, true] {
                let mut obs = Observations::default();
                obs.states.clone_from(&observations.states);
                // Only sparse per-offer counters are provided, as during offline preview.
                if closed {
                    for other in &r.deployments {
                        if let Some(first) = other.offerings.first() {
                            obs.inflight
                                .insert(first.id.clone(), r.capacity_groups[&other.capacity_group]);
                        }
                    }
                }
                let preview = select(&r, &q, &policy, &obs, false).unwrap();
                let live = dispatch(&r, &q, &policy, &obs).unwrap();
                assert!(
                    live.candidates
                        .iter()
                        .map(|c| &c.offer.id)
                        .eq(preview.candidates.iter().map(|c| &c.offer.id))
                );
                if closed {
                    assert!(live.candidates.is_empty());
                }
                if live.candidates.is_empty() {
                    assert_eq!(live.rejected, preview.rejected);
                } else {
                    successes += 1;
                }
            }
        }
    }
    assert!(successes > 0);
}
