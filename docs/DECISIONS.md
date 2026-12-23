# Validate Decisions responses

The `decision.evaluate` operation accepts JSON at three endpoints.

| POST              | Profile                 | Response rule           |
|-------------------|-------------------------|-------------------------|
| /v1/systemone     | typesafe.evaluate.v1    | No provenance           |
| /api/v1/decisions | zato.decisions.v1       | Provenance required     |
| /v1/decisions     | neuraldeep.decisions.v1 | Provider scoring        |

## Choose a contract

The path selects the profile. All requests include `model`, `state` and
`questions`. The last column gives sample request and response errors.

| Profile    | Body    | choice/score confidence | 400 / 502               |
|------------|---------|-------------------------|-------------------------|
| TypeSafe   | 8 MiB   | Formula check           | profile / provenance    |
| ZATO       | 8 MiB   | Formula check           | images / no provenance  |
| NeuralDeep | 256 KiB | Model value             | provenance / bad range  |

HTTP 400 means the gateway rejected the request before forwarding it.
413 means the body exceeded the size limit. 502 means the node sent an
invalid response. ZATO preserves the original calibration.

For an incompatible format, create a distinct path and profile. Translate
formats in an adapter. Publish both profiles and compare their responses
on the same examples. Migrate clients by explicitly changing the path.
Retire the old route only after the agreed migration. Never infer the
profile from JSON fields.

## Request

Start with the [single-question example][example]. Supply `model`, `state`
and `questions`. Both `state` and each question's `instructions` accept a
nonempty string, object or array. A node may enforce a smaller body limit
than the profile. Supply 1–32 questions with distinct nonempty names and
separate instructions.

- `choice` accepts 2–52 labels in `criteria`. Each value is a nonempty
  string or null. Forwarding preserves question and option order.
- `noul` accepts either no `criteria` or a map describing `true` and `false`.
- `score` requires 2–10 ordered nonempty strings in `criteria`.

Temporary test nodes advertise `state` and `questions` as parameters. Routing
checks `features` for each requested type. The native ZATO profile also
requires `native_scores`. ZATO uses `provider` for routing and removes it
before forwarding. Streaming, a separate image field and requests for
calibrated scores are unsupported.

## Response

Require `model` with the upstream application ID, `answers` with matching
question names and types, and a `usage` object. Counters are nonnegative
integers. Each answer may include a numeric `x_label_mass` in [0, 1].

### TypeSafe and native ZATO

Require `usage.input_tokens` and `usage.output_tokens`. If `total_tokens`
is present, verify their sum.

The [TypeSafe reference][confidence] gives several rules for confidence.
ZATO uses an absolute tolerance of 0.000001 for calculations and checks
bounds strictly. It leaves probabilities unchanged.

- For `choice`, the keys of `probabilities` must match the labels. Values
  must sum to 1. The selected label must have maximum probability p.
  For n options, require `confidence = (n × p − 1) / (n − 1)`.
- For `noul`, require `noul` in [0, 1] without a separate confidence field.
- For `score`, both `legend` and `probabilities` use string keys from 0
  through n − 1. The legend reproduces the scale labels. Probabilities
  must sum to 1. The `score` is the mean of the indices weighted by pᵢ.
  Let m be the first index with maximum probability, D = Σ pᵢ × |i − m|
  and U = Σ |i − (n − 1) / 2| / n. Require `confidence = max(0, 1 − D / U)`.

Native ZATO also requires provenance. This example uses test values.

```json
{
  "provenance": {
    "model_revision": "test-r1",
    "output_fingerprint": "test-scoring-v1",
    "scoring_mode": "label_probabilities"
  }
}
```

### NeuralDeep

Example models include `frida-decisions` and `clef-flash`. Allow up to 512
options per request. Count the length of `criteria` for `choice` and
`score`, and two options per `noul`. This profile rejects `provenance`.

For `choice` and `score`, the provider defines the confidence formula.
ZATO checks that `confidence` is in [0, 1]. The winning `choice` label must
have maximum probability. For `score`, ZATO checks the legend and the mean.
The probability sum and mean checks allow rounding each number to four
decimal places. The client receives the original values. A `noul` answer
returns a probability in [0, 1].

`usage.questions` and `usage.options` must match the request. Also require
`units_charged`, a boolean `state_truncated` and a nullable `state_tokens`
counter. The console displays `input_tokens` when supplied. State tokens
exclude questions. Accounting stays incomplete without output token data.

### Verify the profile

The model and offer must share an `output_fingerprint` for the exact
weights, processing, scale and calibration. The response header
`X-Zato-Output-Fingerprint` comes from the registry. ZATO checks any
client-supplied expected fingerprint before dispatch and checks the
upstream header if present.

An unexpected scoring mode, unknown response field or mismatch in numbers,
version or profile yields HTTP 502. ZATO never converts between profiles or
falls back to generating JSON through Chat.

[example]: ZATO/examples/api/decisions-request.json
[confidence]: https://docs.typesafe.ai/confidence#how-confidence-is-calculated
