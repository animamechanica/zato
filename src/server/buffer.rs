//! Admission for large buffered payloads. Counters measure body bytes, not
//! heap usage. Ordinary requests stay on the existing global slot budget.
use super::{Fault, Permit, Scope, Server, Shared};
use crate::http::encoding::Coding;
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

pub(crate) fn json_limit(route: &Binding, headers: &HeaderMap) -> Option<usize> {
    use zato::registry::{CHAT, DECISION, SPEAKER};
    if route.request != "json"
        && !(route.operation == SPEAKER && crate::http::content_type(headers, "application/json"))
    {
        return None;
    }
    Some(match route.operation.as_str() {
        SPEAKER => 12 * MIB,
        CHAT => crate::chat::MAX_BYTES,
        DECISION if route.profile == crate::decisions::NEURALDEEP => 256 * 1024,
        DECISION | "image.generate" | "music.generate" => 8 * MIB,
        _ => MIB,
    })
}

impl Permit {
    // The compressed buffer is gone. Keep only the normal charge for the
    // decoded input while waiting for inference. Like drop, this only ever
    // decreases shared counts, including during a supervised upgrade.
    pub(crate) fn decoded_input(mut self, bytes: usize) -> Option<Self> {
        if bytes <= MIB {
            return None;
        }
        let Scope::Buffer(Pool::Input, reserved) = &mut self.scope else {
            unreachable!("input reservation")
        };
        let mut live = self.server.live.lock().unwrap();
        live.counts.buffers[Pool::Input as usize] -= *reserved - bytes;
        *reserved = bytes;
        let _ = live.publish();
        drop(live);
        Some(self)
    }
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
        let Some(max) = json_limit(route, headers) else {
            return Ok(None);
        };
        // Compressed Content-Length does not bound the decoded document.
        // Reserve both buffers even for tiny compressed bodies.
        if headers.contains_key(header::CONTENT_ENCODING) {
            let wire = crate::http::single(headers, "content-length")?
                .and_then(|v| v.parse::<usize>().ok())
                .unwrap_or(max);
            if wire > max {
                return Err(crate::http::TOO_LARGE);
            }
            return self.reserve_bytes(Pool::Input, max + wire);
        }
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
    pub(crate) async fn response(
        self,
        body: serde_json::Value,
        coding: Option<Coding>,
        trace: &mut zato::usage::Trace,
    ) -> Response {
        let started = std::time::Instant::now();
        if self.hold.is_none() && coding.is_none() {
            let res = axum::Json(body).into_response();
            trace.diagnostics.add("response", started.elapsed());
            return res;
        }
        let Ok(mut bytes) = serde_json::to_vec(&body) else {
            return crate::http::UPSTREAM.into_response();
        };
        drop(body);
        trace.diagnostics.add("response", started.elapsed());
        let mut hold = self.hold;
        if let Some(c) = coding {
            let start = std::time::Instant::now();
            let Ok((encoded, retained)) = c.compress(bytes.into(), hold).await else {
                trace.diagnostics.failure = Some("compression_error");
                return crate::http::UPSTREAM.into_response();
            };
            hold = retained;
            trace.diagnostics.add("compress", start.elapsed());
            trace.diagnostics.response_encoding = Some(c.name());
            trace.diagnostics.wire_output_bytes = Some(encoded.len());
            bytes = encoded;
        }
        let data = match hold {
            Some(hold) => Bytes::from_owner(Reserved { bytes, _hold: hold }),
            None => bytes.into(),
        };
        let mut res = ([(header::CONTENT_TYPE, "application/json")], data).into_response();
        if let Some(c) = coding {
            c.mark(&mut res);
        }
        res
    }
}
