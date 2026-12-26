//! Only authenticated inference JSON can opt in to a single gzip member.
use super::{Fault, INVALID, TOO_LARGE, content_type, single};
use crate::server::{Permit, buffer::json_limit};
use axum::{
    body::{Body, to_bytes},
    extract::Request,
    http::header,
};
use std::{
    io::Read,
    time::{Duration, Instant},
};
use zato::{registry::Binding, usage::Trace};

fn inflate(data: &[u8], max: usize) -> Result<Vec<u8>, Fault> {
    let mut reader = flate2::bufread::GzDecoder::new(data);
    // The trailer size is only a capacity hint. Do not trust it as a limit.
    let hint = data
        .last_chunk::<4>()
        .map_or(0, |n| u32::from_le_bytes(*n) as usize);
    let mut body = Vec::with_capacity(hint.min(max));
    // Read through the trailer (CRC and length), but never past max + 1.
    reader
        .by_ref()
        .take(max as u64)
        .read_to_end(&mut body)
        .map_err(|_| INVALID)?;
    if body.len() == max && reader.read(&mut [0]).map_err(|_| INVALID)? != 0 {
        return Err(TOO_LARGE);
    }
    if !reader.into_inner().is_empty() {
        return Err(INVALID);
    }
    Ok(body)
}

pub(super) async fn prepare(
    req: Request,
    route: &Binding,
    hold: Option<Permit>,
    trace: &mut Trace,
) -> Result<(Request, Option<Permit>), Fault> {
    let Some(coding) = single(req.headers(), "content-encoding")? else {
        return Ok((req, hold));
    };
    if !coding.eq_ignore_ascii_case("gzip") || !content_type(req.headers(), "application/json") {
        return Err(INVALID);
    }
    let max = json_limit(route, req.headers()).ok_or(INVALID)?;
    trace.diagnostics.encoding = Some("gzip");
    let (mut parts, body) = req.into_parts();
    let data = tokio::time::timeout(Duration::from_secs(10), to_bytes(body, max))
        .await
        .map_err(|_| {
            trace.diagnostics.failure = Some("upload_timeout");
            INVALID
        })?
        .map_err(|_| TOO_LARGE)?;
    trace.diagnostics.wire_bytes = Some(data.len());
    let start = Instant::now();
    // Keep the reservation alive even if the request is cancelled while decoding.
    let (decoded, hold) = tokio::task::spawn_blocking(move || (inflate(&data, max), hold))
        .await
        .map_err(|_| INVALID)?;
    trace.diagnostics.add("inflate", start.elapsed());
    let decoded = decoded.inspect_err(|e| {
        trace.diagnostics.failure = Some(if e.0 == 413 {
            "input_size"
        } else {
            "gzip_decode"
        })
    })?;
    let hold = hold.and_then(|permit| permit.decoded_input(decoded.len()));
    parts.headers.remove(header::CONTENT_ENCODING);
    parts.headers.remove(header::CONTENT_LENGTH);
    Ok((Request::from_parts(parts, Body::from(decoded)), hold))
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::{Compression, write::GzEncoder};
    use std::io::Write;

    #[test]
    fn exact_limit_still_requires_a_valid_trailer() {
        let mut gz = GzEncoder::new(Vec::new(), Compression::fast());
        gz.write_all(b"{}").unwrap();
        let data = gz.finish().unwrap();
        assert_eq!(inflate(&data, 2).unwrap(), b"{}");
        assert_eq!(inflate(&data, 1).unwrap_err().0, 413);
        assert_eq!(inflate(&data[..data.len() - 1], 2).unwrap_err().0, 400);
    }
}
