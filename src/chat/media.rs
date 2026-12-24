//! Validate the wire representation without fetching, storing or converting
//! attachments. Selection gets only the required feature names.
use crate::http::{Fault, INVALID};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::BTreeSet;
use zato::selection::Request;

const INPUT: &[&str] = &["image", "audio", "video", "file"];
const OUTPUT: &[&str] = &["audio", "image", "video"];
pub const REMOTE: &str = "remote_media";

pub fn advertised(row: &Value) -> Vec<String> {
    let mut features = Vec::new();
    for (direction, names) in [("input", INPUT), ("output", OUTPUT)] {
        let field = format!("{direction}_modalities");
        let listed = row["architecture"][&field]
            .as_array()
            .or_else(|| row[&field].as_array());
        for name in names {
            let present = listed.map_or_else(
                || {
                    direction == "input"
                        && *name == "image"
                        && row["capabilities"]
                            .as_array()
                            .is_some_and(|caps| caps.iter().any(|c| c == "vision"))
                },
                |list| list.iter().any(|v| v == name),
            );
            if present {
                features.push(format!("{direction}_{name}"));
            }
        }
    }
    features
}

pub fn architecture(features: &BTreeSet<&str>) -> Value {
    let list = |direction: &str, names: &[&'static str]| {
        let mut values = vec!["text"];
        for name in names {
            if features.contains(format!("{direction}_{name}").as_str()) {
                values.push(*name);
            }
        }
        values
    };
    json!({"input_modalities":list("input", INPUT),"output_modalities":list("output", OUTPUT)})
}

pub fn is_media(name: &str) -> bool {
    name == REMOTE
        || name
            .strip_prefix("input_")
            .is_some_and(|v| INPUT.contains(&v))
        || name
            .strip_prefix("output_")
            .is_some_and(|v| OUTPUT.contains(&v))
}

// Replace only media capabilities. Never copy them from another model.
pub fn configure(offer: &mut Value, media: &[String]) -> Result<(), Fault> {
    if media.iter().any(|name| !is_media(name))
        || media.iter().collect::<BTreeSet<_>>().len() != media.len()
        || media.iter().any(|s| s == REMOTE)
            && !media
                .iter()
                .any(|s| matches!(s.as_str(), "input_image" | "input_video" | "input_audio"))
    {
        return Err(INVALID);
    }
    let features = offer["features"].as_array_mut().ok_or(INVALID)?;
    features.retain(|v| !v.as_str().is_some_and(is_media));
    features.extend(media.iter().map(|s| json!(s)));
    let params = offer["parameters"].as_array_mut().ok_or(INVALID)?;
    params.retain(|p| p != "audio");
    if media.iter().any(|s| s.starts_with("output_")) && !params.iter().any(|p| p == "modalities") {
        params.push(json!("modalities"));
    }
    if media.iter().any(|s| s == "output_audio") {
        params.push(json!("audio"));
    }
    Ok(())
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
enum Part<'a> {
    Text {
        text: &'a str,
    },
    ImageUrl {
        #[serde(borrow)]
        image_url: Image<'a>,
    },
    AudioUrl {
        #[serde(borrow)]
        audio_url: Url<'a>,
    },
    VideoUrl {
        #[serde(borrow)]
        video_url: Url<'a>,
    },
    InputAudio {
        #[serde(borrow)]
        input_audio: Audio<'a>,
    },
    File {
        #[serde(borrow)]
        file: File<'a>,
    },
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Url<'a> {
    url: &'a str,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Image<'a> {
    url: &'a str,
    detail: Option<&'a str>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Audio<'a> {
    data: &'a str,
    format: &'a str,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct File<'a> {
    file_data: &'a str,
    filename: Option<&'a str>,
}

fn base64(data: &str) -> Result<(), Fault> {
    if data.is_empty() {
        return Err(INVALID);
    }
    // Bound the temporary decoded bytes. Only the final quartet may be padded.
    let mut chunks = data.as_bytes().chunks(16 * 1024).peekable();
    while let Some(chunk) = chunks.next() {
        if (chunks.peek().is_some() && chunk.contains(&b'=')) || STANDARD.decode(chunk).is_err() {
            return Err(INVALID);
        }
    }
    Ok(())
}

fn inline(data: &str, kind: Option<&str>) -> Result<(), Fault> {
    let (mime, data) = data
        .strip_prefix("data:")
        .and_then(|s| s.split_once(";base64,"))
        .ok_or(INVALID)?;
    let (ty, sub) = mime.split_once('/').ok_or(INVALID)?;
    if kind.is_some_and(|name| name != ty)
        || [ty, sub].iter().any(|s| {
            s.is_empty()
                || !s
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b".+-_".contains(&c))
        })
    {
        return Err(INVALID);
    }
    base64(data)
}

fn source(raw: &str, kind: &str, q: &mut Request) -> Result<(), Fault> {
    if raw.starts_with("data:") {
        return inline(raw, Some(kind));
    }
    // Remote URLs require separate consent on the offer. Only the provider
    // can enforce network policy at the point of resolution and retrieval.
    if raw.len() > 8192
        || raw
            .chars()
            .any(|c| c.is_control() || c.is_whitespace() || c == '\\')
        || !(raw.starts_with("https://") || raw.starts_with("http://"))
    {
        return Err(INVALID);
    }
    let url = reqwest::Url::parse(raw).map_err(|_| INVALID)?;
    if !url.has_host() || !url.username().is_empty() || url.password().is_some() {
        return Err(INVALID);
    }
    q.features.insert(REMOTE.into());
    Ok(())
}

pub(super) fn part(v: &Value, user: bool, q: &mut Request) -> Result<usize, Fault> {
    let kind = match Part::deserialize(v).map_err(|_| INVALID)? {
        Part::Text { text } => return Ok(text.chars().count()),
        _ if !user => return Err(INVALID),
        Part::ImageUrl { image_url: image } => {
            if !matches!(
                image.detail,
                None | Some("auto" | "low" | "high" | "original")
            ) {
                return Err(INVALID);
            }
            source(image.url, "image", q)?;
            "input_image"
        }
        Part::AudioUrl { audio_url } => {
            source(audio_url.url, "audio", q)?;
            "input_audio"
        }
        Part::VideoUrl { video_url } => {
            source(video_url.url, "video", q)?;
            "input_video"
        }
        Part::InputAudio { input_audio: audio } => {
            if !matches!(
                audio.format,
                "wav" | "mp3" | "flac" | "ogg" | "opus" | "webm" | "aac" | "m4a" | "pcm16"
            ) {
                return Err(INVALID);
            }
            base64(audio.data)?;
            "input_audio"
        }
        Part::File { file } => {
            if file.filename.is_some_and(|s| {
                s.is_empty()
                    || s.len() > 255
                    || matches!(s, "." | "..")
                    || s.chars().any(|c| c.is_control() || matches!(c, '/' | '\\'))
            }) {
                return Err(INVALID);
            }
            if file.file_data.starts_with("data:") {
                inline(file.file_data, None)?;
            } else {
                base64(file.file_data)?;
            }
            "input_file"
        }
    };
    q.features.insert(kind.into());
    Ok(0)
}

pub(super) fn output(
    modes: Option<&Value>,
    audio: Option<&Value>,
    q: &mut Request,
) -> Result<(), Fault> {
    if let Some(value) = modes {
        let names = value
            .as_array()
            .filter(|a| !a.is_empty() && a.len() <= OUTPUT.len() + 1)
            .ok_or(INVALID)?;
        for (i, v) in names.iter().enumerate() {
            let s = v.as_str().ok_or(INVALID)?;
            if names[..i].contains(v) || s != "text" && !OUTPUT.contains(&s) {
                return Err(INVALID);
            }
            if s != "text" {
                q.features.insert(format!("output_{s}"));
            }
        }
    }
    if q.features.contains("output_audio") != audio.is_some() {
        return Err(INVALID);
    }
    if let Some(a) = audio
        && (a.as_object().is_none_or(|o| o.len() != 2)
            || !a["voice"]
                .as_str()
                .is_some_and(|v| !v.trim().is_empty() && v.len() <= 128)
            || !matches!(
                a["format"].as_str(),
                Some("wav" | "mp3" | "flac" | "opus" | "aac" | "pcm16")
            ))
    {
        return Err(INVALID);
    }
    Ok(())
}
