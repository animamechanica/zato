//! Optional USD estimates. Prices are captured when a route is chosen, and
//! applied once to the final usage report. No admission or billing decisions.
use crate::{
    registry::{CHAT, DECISION, EMBED, RESPONSES},
    usage::Usage,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Clone, Copy, Default, PartialEq, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Rates {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub input_per_million: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub output_per_million: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cache_read_per_million: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cache_write_per_million: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub audio_per_minute: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub characters_per_million: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub per_request: Option<f64>,
}

#[derive(Clone, Copy, Default, PartialEq, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Pricing {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rate: Option<Rates>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reference: Option<Rates>,
}

fn valid(n: f64) -> bool {
    (0.0..=1_000_000_000.0).contains(&n)
}

fn number(v: &Value) -> Option<f64> {
    v.as_f64()
        .or_else(|| v.as_str()?.parse().ok())
        .filter(|n| valid(*n))
}

// A bare "cost" can be credits or a different currency.
pub(crate) fn reported(raw: &Value) -> Option<f64> {
    number(&raw["cost_usd"]).or_else(|| {
        raw["currency"]
            .as_str()?
            .eq_ignore_ascii_case("USD")
            .then_some(&raw["cost"])
            .and_then(number)
    })
}

impl Rates {
    pub fn valid_for(&self, op: &str) -> bool {
        let Self {
            input_per_million: input,
            output_per_million: output,
            cache_read_per_million: read,
            cache_write_per_million: write,
            audio_per_minute: audio,
            characters_per_million: chars,
            per_request: request,
        } = *self;
        let rates = [input, output, read, write, audio, chars, request];
        if rates.iter().all(Option::is_none) || !rates.into_iter().flatten().all(valid) {
            return false;
        }
        if (input.is_some() || output.is_some() || read.is_some() || write.is_some())
            && (input.is_none()
                || !matches!(op, CHAT | RESPONSES | DECISION | EMBED)
                || output.is_some() != (op != EMBED))
        {
            return false;
        }
        (audio.is_none() || op.starts_with("audio.") && op != "audio.speak")
            && (chars.is_none() || op == "audio.speak")
    }

    // Catalogs may provide explicit ZATO units, or OpenRouter's USD per
    // token. Reject malformed or mixed units without rejecting the model.
    pub fn advertised(row: &Value) -> Option<Self> {
        let p = &row["pricing"];
        let obj = p.as_object()?;
        if obj
            .get("currency")
            .is_some_and(|v| !v.as_str().is_some_and(|s| s.eq_ignore_ascii_case("USD")))
            || obj
                .get("overrides")
                .is_some_and(|v| !v.as_array().is_some_and(Vec::is_empty))
        {
            return None;
        }
        let mut rates = Self::default();
        for (key, value) in obj {
            let (field, scale) = match key.as_str() {
                "input_per_million" => (&mut rates.input_per_million, 1.),
                "output_per_million" => (&mut rates.output_per_million, 1.),
                "cache_read_per_million" => (&mut rates.cache_read_per_million, 1.),
                "cache_write_per_million" => (&mut rates.cache_write_per_million, 1.),
                "audio_per_minute" => (&mut rates.audio_per_minute, 1.),
                "characters_per_million" => (&mut rates.characters_per_million, 1.),
                "per_request" | "request" => (&mut rates.per_request, 1.),
                "prompt" => (&mut rates.input_per_million, 1e6),
                "completion" => (&mut rates.output_per_million, 1e6),
                "input_cache_read" => (&mut rates.cache_read_per_million, 1e6),
                "input_cache_write" => (&mut rates.cache_write_per_million, 1e6),
                "currency" | "overrides" => continue,
                _ if number(value) == Some(0.) => continue,
                _ => return None,
            };
            let n = number(value)? * scale;
            if !valid(n) || field.replace(n).is_some() {
                return None;
            }
        }
        (rates != Self::default()).then_some(rates)
    }

    pub fn for_operation(mut self, op: &str) -> Option<Self> {
        if op == EMBED && self.output_per_million == Some(0.) {
            self.output_per_million = None;
        }
        self.valid_for(op).then_some(self)
    }

    fn amount(self, usage: &Usage) -> Option<f64> {
        let mut total = self.per_request.unwrap_or_default();
        if let Some(input) = self.input_per_million {
            if !usage.complete && !usage.from_timings {
                return None;
            }
            let read = usage.input_cache_read.unwrap_or_default();
            let write = usage.input_cache_write.unwrap_or_default();
            let regular = usage.prompt_tokens?.checked_sub(read)?.checked_sub(write)?;
            total += (regular as f64 * input
                + read as f64 * self.cache_read_per_million.unwrap_or(input)
                + write as f64 * self.cache_write_per_million.unwrap_or(input))
                / 1e6;
            if let Some(output) = self.output_per_million {
                total += usage.completion_tokens? as f64 * output / 1e6;
            }
        }
        if let Some(rate) = self.audio_per_minute {
            total += usage.service.get("audio_seconds")?.as_f64()? * rate / 60.;
        }
        if let Some(rate) = self.characters_per_million {
            total += usage.service.get("tts_characters")?.as_u64()? as f64 * rate / 1e6;
        }
        (total.is_finite() && total >= 0.).then_some(total)
    }
}

#[derive(Default)]
pub struct Quote {
    pub manual: Pricing,
    pub provider: Option<Rates>,
}

#[derive(Serialize, Debug)]
pub struct Estimate {
    pub estimated_usd: Option<f64>,
    pub cloud_usd: Option<f64>,
    pub savings_usd: Option<f64>,
    pub source: Option<&'static str>,
}

impl Quote {
    pub const EMPTY: Self = Self {
        manual: Pricing {
            rate: None,
            reference: None,
        },
        provider: None,
    };
    pub fn estimate(&self, usage: &Usage, outcome: &str) -> Option<Estimate> {
        if outcome != "ok" && !(outcome == "incomplete" && usage.complete) {
            return None;
        }
        let (estimated_usd, source) = if let Some(rate) = self.manual.rate {
            (rate.amount(usage), Some("manual"))
        } else if let Some(cost) = usage.reported_usd {
            (Some(cost), Some("usage"))
        } else if let Some(rate) = self.provider {
            (rate.amount(usage), Some("catalog"))
        } else {
            (None, None)
        };
        let cloud_usd = self.manual.reference.and_then(|r| r.amount(usage));
        // A reference alone compares with zero marginal provider fees. A
        // configured but unmeasurable cost must never be treated as free.
        let savings_usd = cloud_usd
            .zip(estimated_usd.or_else(|| source.is_none().then_some(0.)))
            .map(|(cloud, local)| cloud - local);
        (estimated_usd.is_some() || cloud_usd.is_some()).then_some(Estimate {
            estimated_usd,
            cloud_usd,
            savings_usd,
            source,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn rates(v: Value, op: &str) -> Rates {
        Rates::advertised(&json!({"pricing":v}))
            .unwrap()
            .for_operation(op)
            .unwrap()
    }
    fn close(got: Option<f64>, want: f64) {
        assert!((got.unwrap() - want).abs() < 1e-12, "{got:?} != {want}");
    }

    #[test]
    fn catalog_units_and_disjoint_cache_pricing() {
        let r = rates(
            json!({"prompt":"0.000002","completion":"0.000008",
            "input_cache_read":"0.0000005","input_cache_write":"0.000003","request":"0.001"}),
            CHAT,
        );
        let mut u = Usage::from_chat(&json!({"prompt_tokens":100, "completion_tokens":20,
            "prompt_tokens_details":{"cache_write_tokens":10,"cached_tokens":50},
            "completion_tokens_details":{"reasoning_tokens":8}}));
        close(r.amount(&u), 0.001295);
        u.input_cache_write = Some(60);
        assert!(r.amount(&u).is_none());
        assert!(r.amount(&Usage::default()).is_none());
        for v in [
            json!({"prompt":"-1","completion":"-1"}),
            json!({"prompt":"NaN"}),
            json!({"per_request":-1}),
            json!({"request":1,"currency":"EUR"}),
            json!({"prompt":"0.01","input_per_million":5}),
            json!({"request":0,"overrides":[{}]}),
            json!({"request":1,"unit":"hour"}),
            json!({}),
        ] {
            assert!(Rates::advertised(&json!({"pricing":v})).is_none());
        }
        let r = rates(json!({"prompt":"0","completion":"0"}), EMBED);
        close(
            r.amount(&Usage::from_embeddings(&json!({"prompt_tokens":30}))),
            0.,
        );
        assert!(!r.valid_for(CHAT));
        assert!(!r.valid_for("audio.transcribe"));
    }

    #[test]
    fn priority_and_negative_savings() {
        let mut q = Quote {
            manual: Pricing {
                rate: None,
                reference: Some(rates(
                    json!({"input_per_million":1,"output_per_million":5}),
                    RESPONSES,
                )),
            },
            provider: Some(rates(json!({"per_request":0.012}), RESPONSES)),
        };
        let mut usage =
            Usage::from_responses(&json!({"input_tokens":1000,"output_tokens":200,"cost":5}));
        let estimate = q.estimate(&usage, "ok").unwrap();
        assert_eq!(estimate.source, Some("catalog"));
        close(estimate.estimated_usd, 0.012);
        close(estimate.cloud_usd, 0.002);
        close(estimate.savings_usd, -0.010);
        usage.reported_usd = reported(&json!({"cost":0.03,"currency":"USD"}));
        close(q.estimate(&usage, "ok").unwrap().estimated_usd, 0.03);
        q.manual.rate = Some(rates(json!({"per_request":0}), CHAT));
        close(q.estimate(&usage, "ok").unwrap().estimated_usd, 0.);
        assert!(q.estimate(&usage, "cancelled").is_none());
        assert!(q.estimate(&Usage::default(), "incomplete").is_none());
        assert!(Quote::EMPTY.estimate(&Usage::default(), "ok").is_none());
        assert_eq!(reported(&json!({"cost_usd":"0.00002"})), Some(0.00002));
    }

    #[test]
    fn speech_and_reference_only_do_not_imply_a_known_spend() {
        let audio = rates(
            json!({"currency":"USD","audio_per_minute":0.006}),
            "audio.transcribe",
        );
        let u = Usage::from_transcription(&json!({"duration":3600}), false);
        for op in [
            "audio.transcribe",
            "audio.realtime",
            "audio.vad",
            "audio.diarize",
            "audio.embed.speaker",
        ] {
            assert!(audio.valid_for(op));
        }
        assert!(!audio.valid_for("audio.speak"));
        let q = Quote {
            manual: Pricing {
                rate: None,
                reference: Some(audio),
            },
            provider: None,
        };
        let estimate = q.estimate(&u, "ok").unwrap();
        assert_eq!(estimate.estimated_usd, None);
        close(estimate.cloud_usd, 0.36);
        close(estimate.savings_usd, 0.36);
        assert!(q.estimate(&Usage::default(), "ok").is_none());
        let mut tts = Usage::default();
        tts.service.insert("tts_characters", json!(200));
        close(
            rates(json!({"characters_per_million":15}), "audio.speak").amount(&tts),
            0.003,
        );
    }

    #[test]
    fn unmeasured_price_is_not_zero_and_history_round_trips() {
        let q = Quote {
            manual: Pricing {
                rate: Some(rates(json!({"audio_per_minute":1}), "audio.transcribe")),
                reference: Some(rates(json!({"per_request":2}), "audio.transcribe")),
            },
            provider: None,
        };
        let e = q.estimate(&Usage::default(), "ok").unwrap();
        assert!(e.savings_usd.is_none() && e.estimated_usd.is_none());
        let mut a = crate::rollup::Totals::default();
        let mut b = crate::rollup::Summary::default();
        b.record(&json!({"cost":e}));
        b.record(&json!({"cost":{"cloud_usd":0.00000004,"savings_usd":0.00000004}}));
        b.record(&json!({"cost":{"estimated_usd":0.1,"cloud_usd":0.03,"savings_usd":-0.07}}));
        b.record(&json!({"cost":{"estimated_usd":0}}));
        let raw = serde_json::to_string(&b.totals).unwrap();
        a.merge(&serde_json::from_str(&raw).unwrap());
        a.merge(&b.totals);
        let report = a.result();
        assert_eq!(
            report["cost"],
            json!({"cloud_usd":4.06000008,"savings_usd":-0.13999992,
            "estimated_usd":0.2,"priced_calls":4,"cloud_calls":6,"savings_calls":4,"reference_only_calls":2})
        );
    }
}
