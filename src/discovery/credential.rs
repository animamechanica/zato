//! Only a server-side connection, never a request-supplied URL, can receive
//! a replacement credential. Publication rechecks the operator and revision.
use super::*;

#[derive(Clone, Copy, Default, PartialEq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(super) enum Kind {
    #[default]
    Openai,
    Zato,
}

pub(super) async fn validate(
    s: &Shared,
    key: &str,
    gateway: bool,
    required: bool,
) -> Result<(), Fault> {
    if key.len() > 4096
        || key.bytes().any(|b| !b.is_ascii_graphic())
        || key.starts_with("op_")
        || key.starts_with("zs_")
        || key.starts_with("zk_") != gateway
        || (required && key.is_empty())
    {
        return Err(INVALID);
    }
    if gateway {
        let (id, secret) = key.split_once('.').ok_or(INVALID)?;
        if id.len() != 35
            || secret.len() != 64
            || !id[3..]
                .bytes()
                .chain(secret.bytes())
                .all(|b| b.is_ascii_hexdigit())
        {
            return Err(INVALID);
        }
        // Never send a local key to another address, even after revocation.
        if s.store.issued_here(id.to_owned()).await? {
            return Err(Fault(400, "local_key"));
        }
    }
    Ok(())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Replacement {
    key: String,
}

pub async fn replace_key(
    State(app): State<Runtime>,
    State(s): State<Shared>,
    axum::extract::Path(id): axum::extract::Path<String>,
    h: HeaderMap,
    req: Request,
) -> Result<Json<Value>, Fault> {
    if crate::admin::expected(&h)? != s.revision {
        return Err(CONFLICT);
    }
    let (body, _) = http::read_json::<Replacement>(req, 8192).await?;
    let up = s.upstreams.get(&id).ok_or(INVALID)?;
    validate(&s, &body.key, up.gateway.is_some(), true).await?;
    let _guard = s.discovery.lock.try_lock().map_err(|_| UNAVAILABLE)?;
    if app.current.read().unwrap().revision != s.revision {
        return Err(CONFLICT);
    }
    let next = up.with_key(&body.key).map_err(|_| INVALID)?;
    let catalog = inventory(&next).await?;
    let d = s
        .bundle
        .registry
        .deployments
        .iter()
        .find(|d| d.id == id)
        .ok_or(INVALID)?;
    if !catalog.missing_offers(d).is_empty() {
        return Err(Fault(400, "missing_models"));
    }
    let store = s.store.clone();
    let file = tokio::task::spawn_blocking(move || crate::transport::save_key(&store, &body.key))
        .await
        .map_err(|_| UNAVAILABLE)?
        .map_err(|_| UNAVAILABLE)?;
    let new = app
        .publish(
            http::bearer(&h)?,
            s.revision,
            Change::Credential(id, Box::new(next), file),
        )
        .await?;
    Ok(Json(json!({"revision":new.revision})))
}
