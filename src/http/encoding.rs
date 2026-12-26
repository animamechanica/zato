//! Negotiate once, before any operation with side effects. Never pass the
//! client's compression preferences through to a model.
use axum::{
    body::{Body, Bytes, to_bytes},
    extract::Request,
    http::{HeaderMap, HeaderValue, StatusCode, header},
    middleware::Next,
    response::{IntoResponse, Response},
};
use brotli::CompressorWriter;
use flate2::{Compression, write::GzEncoder};
use std::io::{self, Write};

#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) enum Coding {
    Gzip,
    Br,
}

#[derive(Default)]
pub(crate) struct Preferences {
    gzip: Option<f32>,
    br: Option<f32>,
    identity: Option<f32>,
    wildcard: Option<f32>,
}

impl Preferences {
    pub fn parse(headers: &HeaderMap) -> Self {
        let mut p = Self::default();
        for token in headers
            .get_all(header::ACCEPT_ENCODING)
            .iter()
            .filter_map(|v| v.to_str().ok())
            .flat_map(|v| v.split(','))
        {
            let (name, quality) = match token.trim().split_once(';') {
                None => (token.trim(), 1.0),
                Some((name, param)) => {
                    let q = param
                        .split_once('=')
                        .filter(|(k, _)| k.trim().eq_ignore_ascii_case("q"))
                        .and_then(|(_, v)| v.trim().parse::<f32>().ok())
                        .filter(|q| (0.0..=1.0).contains(q))
                        .unwrap_or(0.0);
                    (name.trim(), q)
                }
            };
            if name.eq_ignore_ascii_case("gzip") || name.eq_ignore_ascii_case("x-gzip") {
                p.gzip = Some(quality);
            } else if name.eq_ignore_ascii_case("br") {
                p.br = Some(quality);
            } else if name.eq_ignore_ascii_case("identity") {
                p.identity = Some(quality);
            } else if name == "*" {
                p.wildcard = Some(quality);
            }
        }
        p
    }

    // An explicit coding wins over '*'. Identity is the fallback unless
    // explicitly preferred or forbidden. No header keeps the ordinary body.
    pub fn choose(&self, gzip: bool, br: bool) -> Result<Option<Coding>, StatusCode> {
        let q = |v: Option<f32>, enabled| {
            if enabled {
                v.or(self.wildcard).unwrap_or(0.)
            } else {
                0.
            }
        };
        let (gz, br) = (q(self.gzip, gzip), q(self.br, br));
        let best = gz.max(br);
        if best > 0. && best >= self.identity.unwrap_or(0.) {
            Ok(Some(if br >= gz { Coding::Br } else { Coding::Gzip }))
        } else if self.identity == Some(0.)
            || (self.identity.is_none() && self.wildcard == Some(0.))
        {
            Err(StatusCode::NOT_ACCEPTABLE)
        } else {
            Ok(None)
        }
    }
}

impl Coding {
    pub fn name(self) -> &'static str {
        match self {
            Self::Gzip => "gzip",
            Self::Br => "br",
        }
    }

    pub fn mark(self, res: &mut Response) {
        let h = res.headers_mut();
        h.remove(header::CONTENT_LENGTH);
        h.insert(
            header::CONTENT_ENCODING,
            HeaderValue::from_static(self.name()),
        );
    }

    // The blocking task can outlive a disconnected client. Retain any
    // large-response reservation until the task returns its output.
    pub async fn compress<T: Send + 'static>(
        self,
        input: Bytes,
        hold: T,
    ) -> io::Result<(Vec<u8>, T)> {
        let encode = move |data: Bytes| {
            let mut writer = Encoder::new(self);
            writer.write(&data)?;
            writer.finish().map(|bytes| (bytes, hold))
        };
        if input.len() <= 32 * 1024 {
            encode(input)
        } else {
            tokio::task::spawn_blocking(move || encode(input)).await?
        }
    }
}

// One compressor per response. Flush keeps the dictionary alive across
// chunks, including a split event, a heartbeat, or a single early token.
pub(crate) enum Encoder {
    Gzip(Box<GzEncoder<Vec<u8>>>),
    Br(Box<CompressorWriter<Vec<u8>>>),
}

impl Encoder {
    pub fn new(coding: Coding) -> Self {
        match coding {
            Coding::Gzip => Self::Gzip(Box::new(GzEncoder::new(Vec::new(), Compression::fast()))),
            Coding::Br => Self::Br(Box::new(CompressorWriter::new(Vec::new(), 8192, 3, 18))),
        }
    }

    fn write(&mut self, data: &[u8]) -> io::Result<()> {
        match self {
            Self::Gzip(w) => w.write_all(data),
            Self::Br(w) => w.write_all(data),
        }
    }

    pub fn chunk(&mut self, data: &[u8]) -> io::Result<Bytes> {
        self.write(data)?;
        let out = match self {
            Self::Gzip(w) => {
                w.flush()?;
                w.get_mut()
            }
            Self::Br(w) => {
                w.flush()?;
                w.get_mut()
            }
        };
        Ok(std::mem::take(out).into())
    }

    pub fn finish(self) -> io::Result<Vec<u8>> {
        match self {
            Self::Gzip(w) => w.finish(),
            Self::Br(w) => Ok(w.into_inner()),
        }
    }
}

pub(crate) async fn api(mut req: Request, next: Next) -> Response {
    let path = req.uri().path();
    if path == "/v1/realtime" {
        return next.run(req).await;
    }
    // Never compress one-time credentials, the strong configuration
    // revision used with If-Match, or raw media.
    let available = !matches!(
        path,
        "/admin/v1/keys" | "/admin/v1/console/session" | "/admin/v1/config" | "/v1/audio/speech"
    ) && !path.ends_with("/result");
    let coding = match Preferences::parse(req.headers()).choose(available, available) {
        Ok(c) => c,
        Err(status) => {
            return super::reply(
                uuid::Uuid::new_v4(),
                Ok((status, [(header::VARY, "Accept-Encoding")]).into_response()),
            );
        }
    };
    if let Some(c) = coding {
        req.extensions_mut().insert(c);
    }
    let mut res = next.run(req).await;
    // Inference encodes before it finishes accounting. The remaining JSON
    // routes (operator, discovery, jobs, errors) already return buffered bodies.
    if let Some(c) = coding
        && super::content_type(res.headers(), "application/json")
        && !res.headers().contains_key(header::CONTENT_ENCODING)
    {
        let body = std::mem::take(res.body_mut());
        let compressed = async {
            c.compress(
                to_bytes(body, usize::MAX).await.map_err(io::Error::other)?,
                (),
            )
            .await
        }
        .await;
        match compressed {
            Ok((bytes, ())) => {
                *res.body_mut() = Body::from(bytes);
                c.mark(&mut res);
            }
            Err(_) => {
                *res.status_mut() = StatusCode::INTERNAL_SERVER_ERROR;
                res.headers_mut().remove(header::CONTENT_LENGTH);
            }
        }
    }
    res.headers_mut()
        .append(header::VARY, HeaderValue::from_static("Accept-Encoding"));
    res
}
