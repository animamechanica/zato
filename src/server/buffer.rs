//! Admission for large buffered payloads. Counters measure wire bytes, not
//! heap usage. Ordinary requests stay on the existing global slot budget.
use super::{Fault, Permit, Scope, Server, Shared};
use axum::{
    body::Bytes,
    http::{HeaderMap, header},
    response::{IntoResponse, Response},
};
use zato::{
    registry::{Binding, Offer},
    selection::Request,
};

const MIB: usize = 1 << 20;
const LARGE_JSON: usize = 32 * MIB;
const MEDIA_OUTPUT: usize = 64 * MIB;

#[derive(Clone, Copy)]
pub(super) enum Pool {
    Input,
    Output,
}

impl Server {
    fn reserve_bytes(self: &Shared, pool: Pool, bytes: usize) -> Result<Option<Permit>, Fault> {
        if bytes <= MIB {
            return Ok(None);
        }
        let limit = match pool {
            Pool::Input => LARGE_JSON,
            Pool::Output => MEDIA_OUTPUT,
        };
        let mut live = self.live.lock().unwrap();
        let peer = live.acquire()?;
        let i = pool as usize;
        let other = peer.as_ref().map_or(0, |(_, c)| c.buffers[i]);
        let used = &mut live.counts.buffers[i];
        if bytes > limit.saturating_sub(other).saturating_sub(*used) {
            return Err(Fault(503, "buffer_capacity"));
        }
        *used += bytes;
        self.permit(&mut live, Scope::Buffer(pool, bytes)).map(Some)
    }

    pub fn input_buffer(
        self: &Shared,
        route: &Binding,
        headers: &HeaderMap,
    ) -> Result<Option<Permit>, Fault> {
        if route.request != "json"
            && !(route.operation == zato::registry::SPEAKER
                && crate::http::content_type(headers, "application/json"))
        {
            return Ok(None);
        }
        // Unknown-length bodies must fit at the route's maximum before reading.
        let max = match route.operation.as_str() {
            zato::registry::SPEAKER => 12 * MIB,
            zato::registry::CHAT
            | zato::registry::DECISION
            | "image.generate"
            | "music.generate" => 8 * MIB,
            _ => MIB,
        };
        let bytes = crate::http::single(headers, "content-length")?
            .and_then(|v| v.parse::<usize>().ok())
            .unwrap_or(max);
        self.reserve_bytes(Pool::Input, bytes.min(max))
    }

    pub fn output_buffer(self: &Shared, q: &Request, offer: &Offer) -> Result<Output, Fault> {
        let media = matches!(
            q.operation.as_str(),
            "image.generate" | crate::audio::DIARIZE
        ) || (q.operation == zato::registry::CHAT
            && !q.features.contains("sse")
            && q.features.iter().any(|f| f.starts_with("output_")));
        let media = media
            || q.operation == "audio.transcribe"
                && (q.parameters.contains("response_format") || q.input_bytes > 8 * 1024 * 1024);
        let ceiling = if media { 32 * MIB } else { MIB };
        let limit = offer
            .limits
            .max_output_bytes
            .unwrap_or(ceiling)
            .min(ceiling);
        Ok(Output {
            limit,
            hold: self.reserve_bytes(Pool::Output, limit)?,
        })
    }
}

pub struct Output {
    pub limit: usize,
    hold: Option<Permit>,
}

// A slow reader can retain a serialized response after the handler returns.
// The final network buffer owns the reservation through the last slice.
struct Reserved {
    bytes: Vec<u8>,
    _hold: Permit,
}

impl AsRef<[u8]> for Reserved {
    fn as_ref(&self) -> &[u8] {
        &self.bytes
    }
}

impl Output {
    pub fn response(self, body: serde_json::Value) -> Response {
        let Some(hold) = self.hold else {
            return axum::Json(body).into_response();
        };
        let Ok(bytes) = serde_json::to_vec(&body) else {
            return crate::http::UPSTREAM.into_response();
        };
        let bytes = Bytes::from_owner(Reserved { bytes, _hold: hold });
        ([(header::CONTENT_TYPE, "application/json")], bytes).into_response()
    }
}
