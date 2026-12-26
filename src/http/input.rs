//! Only authenticated inference JSON can opt in to one gzip or Brotli stream.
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

// A standard Brotli history window can reach 16 MiB independently of the
// body budget. Queue only the actual decode work, never uploads or inference.
static BROTLI_SLOTS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(2);

fn gzip(data: &[u8], max: usize) -> Result<Vec<u8>, Fault> {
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

fn brotli(data: &[u8], max: usize) -> Result<Vec<u8>, Fault> {
    use brotli::{BrotliDecompressStream, BrotliResult, BrotliState, reader::StandardAlloc};

    // Strict mode excludes the nonstandard large-window extension. The stream
    // API exposes unconsumed input, even when a buffered reader would hide it.
    let alloc = StandardAlloc::default();
    let mut state = BrotliState::new_strict(alloc, alloc, alloc);
    let (mut remaining, mut read, mut written, mut total) = (data.len(), 0, 0, 0);
    let mut body = vec![0; data.len().clamp(4096, 128 * 1024).min(max)];
    loop {
        let mut space = body.len() - written;
        match BrotliDecompressStream(
            &mut remaining,
            &mut read,
            data,
            &mut space,
            &mut written,
            &mut body,
            &mut total,
            &mut state,
        ) {
            BrotliResult::ResultSuccess if remaining == 0 => {
                body.truncate(written);
                return Ok(body);
            }
            BrotliResult::NeedsMoreOutput if body.len() < max => {
                body.resize((body.len() * 2).min(max), 0);
            }
            BrotliResult::NeedsMoreOutput => return Err(TOO_LARGE),
            _ => return Err(INVALID),
        }
    }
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
    let br = coding.eq_ignore_ascii_case("br");
    if !(br || coding.eq_ignore_ascii_case("gzip"))
        || !content_type(req.headers(), "application/json")
    {
        return Err(INVALID);
    }
    let max = json_limit(route, req.headers()).ok_or(INVALID)?;
    trace.diagnostics.encoding = Some(if br { "br" } else { "gzip" });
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
    let slot = if br {
        Some(BROTLI_SLOTS.acquire().await.unwrap())
    } else {
        None
    };
    // Keep both reservations alive if the request is cancelled while decoding.
    let (decoded, hold) = tokio::task::spawn_blocking(move || {
        let _slot = slot;
        let body = if br {
            brotli(&data, max)
        } else {
            gzip(&data, max)
        };
        (body, hold)
    })
    .await
    .map_err(|_| INVALID)?;
    trace.diagnostics.add("inflate", start.elapsed());
    let decoded = decoded.inspect_err(|e| {
        trace.diagnostics.failure = Some(if e.0 == 413 {
            "input_size"
        } else if br {
            "br_decode"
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
        assert_eq!(gzip(&data, 2).unwrap(), b"{}");
        assert_eq!(gzip(&data, 1).unwrap_err().0, 413);
        assert_eq!(gzip(&data[..data.len() - 1], 2).unwrap_err().0, 400);
    }

    #[test]
    fn brotli_requires_one_complete_stream_within_limit() {
        // 64 KiB of 'a', encoded with brotli -q 4 -w 22.
        let data = b"\x1b\xff\xff\x00\x24\xc2\xe2\xb1\x40\x72\xef\x01\x00";
        assert_eq!(brotli(data, 65536).unwrap(), vec![b'a'; 65536]);
        assert_eq!(brotli(data, 65535).unwrap_err().0, 413);
        for n in 0..data.len() {
            assert_eq!(brotli(&data[..n], 65536).unwrap_err().0, 400);
        }
        assert_eq!(
            brotli(&[data.as_slice(), b"x"].concat(), 65537)
                .unwrap_err()
                .0,
            400
        );
    }
}
