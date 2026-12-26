//! Evaluate-only decisions. Preserve the order of candidate labels and never
//! synthesize a prediction, a normalized probability or a missing confidence.
use crate::{
    dispatch::Payload,
    http::{Fault, INVALID, UPSTREAM, present, read_json},
};
use axum::extract::Request;
use serde::{
    Deserialize, Deserializer, Serialize, Serializer,
    de::{Error, MapAccess, Visitor},
};
use serde_json::Value;
use std::{collections::HashSet, fmt, marker::PhantomData};
use zato::{
    registry::{Model, Offer},
    selection::{self, Controls},
    usage::Usage,
};

const NATIVE: &str = "zato.decisions.v1";
pub(crate) const NEURALDEEP: &str = "neuraldeep.decisions.v1";
const TOLERANCE: f64 = 1e-6;

// A sorted map would reorder choices before tokenization. A regular JSON
// object would also silently discard repeated question or probability keys.
struct Ordered<T>(Vec<(String, T)>);

impl<T: Serialize> Serialize for Ordered<T> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_map(self.0.iter().map(|(key, value)| (key, value)))
    }
}

impl<'de, T: Deserialize<'de>> Deserialize<'de> for Ordered<T> {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct Object<T>(PhantomData<T>);
        impl<'de, T: Deserialize<'de>> Visitor<'de> for Object<T> {
            type Value = Ordered<T>;

            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                f.write_str("object with unique keys")
            }

            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                let mut entries = Vec::new();
                let mut keys = HashSet::new();
                while let Some(key) = map.next_key::<String>()? {
                    if key.trim().is_empty() || !keys.insert(key.clone()) {
                        return Err(A::Error::custom("empty or duplicate key"));
                    }
                    entries.push((key, map.next_value()?));
                }
                Ok(Ordered(entries))
            }
        }
        d.deserialize_map(Object(PhantomData))
    }
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Decision {
    pub model: String,
    state: Value,
    questions: Ordered<Question>,
    #[serde(default, skip_serializing)]
    provider: Controls,
}

#[derive(Deserialize, Serialize)]
#[serde(tag = "type", rename_all = "lowercase", deny_unknown_fields)]
enum Question {
    Choice {
        instructions: Value,
        criteria: Ordered<Option<String>>,
    },
    Noul {
        instructions: Value,
        #[serde(
            default,
            deserialize_with = "present",
            skip_serializing_if = "Option::is_none"
        )]
        criteria: Option<Ordered<String>>,
    },
    Score {
        instructions: Value,
        criteria: Vec<String>,
    },
}

fn content(value: &Value) -> bool {
    match value {
        Value::String(s) => !s.trim().is_empty(),
        Value::Object(o) => !o.is_empty(),
        Value::Array(a) => !a.is_empty(),
        _ => false,
    }
}

impl Question {
    fn options(&self) -> usize {
        match self {
            Self::Choice { criteria, .. } => criteria.0.len(),
            Self::Noul { .. } => 2,
            Self::Score { criteria, .. } => criteria.len(),
        }
    }

    fn feature(&self) -> Result<&'static str, Fault> {
        match self {
            Self::Choice {
                instructions,
                criteria,
            } if content(instructions)
                && (2..=52).contains(&criteria.0.len())
                && criteria
                    .0
                    .iter()
                    .all(|(_, v)| v.as_ref().is_none_or(|s| !s.trim().is_empty())) =>
            {
                Ok("choice")
            }
            Self::Noul {
                instructions,
                criteria,
            } if content(instructions)
                && criteria.as_ref().is_none_or(|c| {
                    c.0.iter().all(|(k, v)| {
                        matches!(k.as_str(), "true" | "false") && !v.trim().is_empty()
                    })
                }) =>
            {
                Ok("noul")
            }
            Self::Score {
                instructions,
                criteria,
            } if content(instructions)
                && (2..=10).contains(&criteria.len())
                && criteria.iter().all(|s| !s.trim().is_empty()) =>
            {
                Ok("score")
            }
            _ => Err(INVALID),
        }
    }
}

impl Decision {
    fn options(&self) -> usize {
        self.questions.0.iter().map(|(_, q)| q.options()).sum()
    }
}

pub async fn parse(req: Request, q: &mut selection::Request) -> Result<Payload<'static>, Fault> {
    let neuraldeep = q.profile == NEURALDEEP;
    let limit = if neuraldeep {
        256 * 1024
    } else {
        8 * 1024 * 1024
    };
    let (mut d, n) = read_json::<Decision>(req, limit).await?;
    if d.model.trim().is_empty()
        || d.model.len() > 256
        || !content(&d.state)
        || !(1..=32).contains(&d.questions.0.len())
        || neuraldeep && d.options() > 512
    {
        return Err(INVALID);
    }
    q.input_bytes = n as i64;
    q.model.clone_from(&d.model);
    q.controls = std::mem::take(&mut d.provider);
    q.parameters.extend(["state".into(), "questions".into()]);
    for (_, question) in &d.questions.0 {
        q.features.insert(question.feature()?.into());
    }
    Ok(Payload::Decision(d))
}

// Only the declared maps and scalar fields may be returned to the caller.
// Validate duplicates while deserializing, before converting to JSON Value.
#[derive(Deserialize, Serialize)]
#[serde(untagged)]
enum AnswerField {
    Number(serde_json::Number),
    Text(String),
    Map(Ordered<Value>),
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Evaluation {
    model: String,
    answers: Ordered<Ordered<AnswerField>>,
    usage: Ordered<Value>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    provenance: Option<Ordered<String>>,
}

pub fn response(bytes: &[u8]) -> Result<Value, Fault> {
    let result: Evaluation = serde_json::from_slice(bytes).map_err(|_| UPSTREAM)?;
    serde_json::to_value(result).map_err(|_| UPSTREAM)
}

fn probability(value: &Value) -> Result<f64, Fault> {
    value
        .as_f64()
        .filter(|v| (0.0..=1.0).contains(v))
        .ok_or(UPSTREAM)
}

fn has_len(object: &Value, size: usize) -> bool {
    object.as_object().is_some_and(|o| o.len() == size)
}

impl Question {
    fn check(&self, answer: &Value, neuraldeep: bool) -> Result<(), Fault> {
        // Some NeuralDeep models round each probability and the score to
        // four decimal places. Bound the total error by the sum of the
        // individual rounding errors, weighted by index for a mean score.
        let rounding = if neuraldeep { 0.00005 } else { 0.0 };
        let mass = answer.get("x_label_mass").map(probability).transpose()?;
        let fields = match self {
            Self::Noul { .. } => 2,
            Self::Choice { .. } => 4,
            Self::Score { .. } => 5,
        };
        if !has_len(answer, fields + usize::from(mass.is_some()))
            || answer["type"] != self.feature().map_err(|_| UPSTREAM)?
        {
            return Err(UPSTREAM);
        }
        let probs = &answer["probabilities"];
        let (p, confidence) = match self {
            Self::Noul { .. } => return probability(&answer["noul"]).map(|_| ()),
            Self::Choice { criteria, .. } => {
                let labels = &criteria.0;
                let n = labels.len() as f64;
                let chosen = answer["choice"].as_str().ok_or(UPSTREAM)?;
                if !labels.iter().any(|(label, _)| label == chosen) {
                    return Err(UPSTREAM);
                }
                let p = labels
                    .iter()
                    .map(|(k, _)| probability(&probs[k]))
                    .collect::<Result<Vec<_>, _>>()?;
                let top = p.iter().copied().fold(0.0, f64::max);
                if probability(&probs[chosen])? != top {
                    return Err(UPSTREAM);
                }
                (p, (!neuraldeep).then(|| (n * top - 1.0) / (n - 1.0)))
            }
            Self::Score { criteria, .. } => {
                let n = criteria.len() as f64;
                let mut p = Vec::new();
                let mut mean = 0.0;
                let mut mode = 0;
                for (i, label) in criteria.iter().enumerate() {
                    let k = i.to_string();
                    if answer["legend"][&k] != *label {
                        return Err(UPSTREAM);
                    }
                    let prob = probability(&probs[&k])?;
                    p.push(prob);
                    mean += i as f64 * prob;
                    if prob > p[mode] {
                        mode = i;
                    }
                }
                let score = answer["score"].as_f64().ok_or(UPSTREAM)?;
                if !has_len(&answer["legend"], p.len())
                    || !(0.0..=n - 1.0).contains(&score)
                    || (score - mean).abs() > TOLERANCE + rounding * (1.0 + n * (n - 1.0) / 2.0)
                {
                    return Err(UPSTREAM);
                }
                // TypeSafe score confidence measures absolute spread around
                // the mode, relative to a uniform scale about its midpoint.
                let expected = (!neuraldeep).then(|| {
                    let spread: f64 = p
                        .iter()
                        .enumerate()
                        .map(|(i, v)| i.abs_diff(mode) as f64 * v)
                        .sum();
                    let uniform = (0..p.len())
                        .map(|i| (i as f64 - (n - 1.0) / 2.0).abs())
                        .sum::<f64>()
                        / n;
                    (1.0 - spread / uniform).max(0.0)
                });
                (p, expected)
            }
        };
        let reported = probability(&answer["confidence"])?;
        if !has_len(probs, p.len())
            || (p.iter().sum::<f64>() - 1.0).abs() > TOLERANCE + rounding * p.len() as f64
            || confidence.is_some_and(|expected| (reported - expected).abs() > TOLERANCE)
        {
            return Err(UPSTREAM);
        }
        Ok(())
    }
}

impl Decision {
    pub fn validate(&self, body: &Value, model: &Model, o: &Offer) -> Result<Usage, Fault> {
        let fingerprint = model.output_fingerprint.as_deref().ok_or(UPSTREAM)?;
        let answers = &body["answers"];
        if o.output_fingerprint != model.output_fingerprint
            || body["model"] != o.response_model()
            || !has_len(answers, self.questions.0.len())
        {
            return Err(UPSTREAM);
        }
        match (o.profile.as_str(), body.get("provenance")) {
            ("typesafe.evaluate.v1" | NEURALDEEP, None) => {}
            (NATIVE, Some(p))
                if has_len(p, 3)
                    && p["model_revision"] == model.revision
                    && p["output_fingerprint"] == fingerprint
                    && p["scoring_mode"] == "label_probabilities" => {}
            _ => return Err(UPSTREAM),
        }
        let neuraldeep = o.profile == NEURALDEEP;
        for (id, question) in &self.questions.0 {
            question.check(&answers[id], neuraldeep)?;
        }
        let raw = &body["usage"];
        if neuraldeep {
            let input = raw.get("input_tokens");
            if !has_len(raw, 5 + usize::from(input.is_some()))
                || raw["questions"].as_u64() != Some(self.questions.0.len() as u64)
                || raw["options"].as_u64() != Some(self.options() as u64)
                || !raw
                    .get("state_tokens")
                    .is_some_and(|v| v.is_u64() || v.is_null())
                || !raw["state_truncated"].is_boolean()
                || !raw["units_charged"].is_u64()
                || input.is_some_and(|v| !v.is_u64())
            {
                return Err(UPSTREAM);
            }
            return Ok(Usage::from_neuraldeep_decisions(raw));
        }
        let usage = Usage::from_responses(raw);
        if !usage.complete || !has_len(raw, 2 + usize::from(raw.get("total_tokens").is_some())) {
            return Err(UPSTREAM);
        }
        Ok(usage)
    }
}
