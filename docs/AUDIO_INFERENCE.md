# Private Audio Inference through ZATO

Use the ZATO **data** URL for clients. Keep the operator key on the control
plane. Audio Inference can listen on loopback without a token when it shares
the gateway host. A directly accessible provider is outside ZATO's access
controls. Use a separate data key for each client.

## Connect and verify

1. Open Nodes → Connect node → OpenAI Compatible. Enter the private origin
   and node ID. Leave the node credential empty for a local unauthenticated
   service. The gateway never copies the caller's Bearer token upstream.
2. Fetch models. Select Audio models for a mixed catalog. Keep the models
   you need. If a name is taken, choose a unique public name. A single
   model can supply both file transcription and Realtime.
3. Test the selection. ZATO uses a short silent WAV for HTTP and checks the
   WebSocket handshake and `session.created`. This checks the protocol,
   not transcription accuracy. Review the draft, routes and grant changes
   before publishing. Failed probes leave the active configuration intact.
4. Issue data keys with `private_only: true`, `allow_fallbacks: false`
   and only the intended provider, operations and public model IDs. Reserve
   enough node and group slots for interactive traffic alongside background
   work. With a single occupied slot the gateway rejects new work before the
   provider can prioritize it. Audio uploads and live sessions are never replayed.
5. Check `GET /v1/models` and `GET /api/v1/catalog` with each **client**
   key. Use the latter to verify operation, profile, formats, limits and
   readiness. Verify a known recording and a denied operation before switching
   clients. Keep the former URL and key available for rollback.

For the operator API follow [publication and revision checks](AGENT_API.md).
Send the node card to `POST /admin/v1/connect` first. Use the returned
`models[].profiles` and `audio_info`. Repeat with `audio_imports` in
place of top-level `model` and `operation`. Here is an example selection
for a node on the same host. Use the IDs and port actually advertised by
your server.

```json
{
  "node": "studio",
  "origin": "http://127.0.0.1:8000",
  "slots": 3,
  "audio_imports": [
    {"model": "multilingual_v2_rnnt"},
    {"model": "mt-sidon-gigaam"},
    {"model": "nemotron-3-diarization", "public": "studio/turns"},
    {"model": "redimnet2-plus"},
    {"model": "silero-vad"}
  ]
}
```

A batch contains up to 32 entries. Each entry selects all compatible
audio input operations unless it specifies one `operation`. Use the
returned digest with `console/inspect` and `config/activate`. When adding
models to an existing node omit origin, slots and credentials.

## Data contract

| Operation | Endpoint | Input and output |
|---|---|---|
| `audio.transcribe` | POST /v1/audio/transcriptions | Multipart `model`, `file`, optional `language`, `response_format`, `chunking_strategy=auto` and `timestamp_granularities[]` |
| `audio.diarize` | POST /v1/audio/diarize | Multipart `model`, `file`. JSON segments with speaker labels or verified `ambient_json` turns |
| `audio.embed.speaker` | POST /v1/audio/embeddings | Multipart `model`, `file`, optional fixed `dimensions`, or Ambient analysis JSON v2 with mono float32 little-endian samples |
| `audio.vad` | POST /v1/audio/vad | Multipart `model`, `file`. Speech segments in seconds |
| `audio.realtime` | WS /v1/realtime | Bearer in the HTTP upgrade header. JSON events, mono PCM16 |

For ASR use `json` by default, `verbose_json` for word or segment
timestamps, and `diarized_json` with `chunking_strategy=auto` for
a joint speech model. A joint model may accept only the last format.
Speaker-labelled transcription requires its own ASR model grant.
It does not grant standalone diarization. Keep joint models out of
ASR-only grants when speaker labels are unwanted. `ambient_json` requires
a verified private extension. Do not mix embedding spaces across encoder
identities, revisions or dimensions. Discovery pins the canonical speaker
model ID from the probe response. A routing alias cannot replace it in
subsequent JSON or multipart results.

```python
import os
from pathlib import Path
from openai import OpenAI

with OpenAI(base_url=os.environ["ZATO_AUDIO_BASE_URL"],
            api_key=os.environ["ZATO_AUDIO_KEY"], max_retries=0,
            timeout=2460) as client:
    result = client.audio.transcriptions.create(
        model="multilingual_v2_rnnt", file=Path("recording.wav"),
        response_format="verbose_json", timestamp_granularities=["word"])
```

Set the base URL to the data endpoint including `/v1`. ZATO accepts up to
256 MiB including multipart framing. A 60-minute mono PCM16 WAV at 16 kHz
is about 110 MiB. Upload within 300 s. ASR and standalone diarization allow
up to 2100 s for upstream headers and a 2460 s request budget. Check timeouts
and upload limits on every proxy and client as well. Discovery respects
smaller advertised duration limits. The default ASR and diarization ceiling
is 14400 s. Voice analysis is limited to 12 MiB and 10 s, VAD to 32 MiB
and 120 s. Standard PCM WAV duration is checked before dispatch. Decoding
and duration enforcement for compressed media remain with the provider.

Set `x-ambient-priority: background` on offline work. Read the actual
`x-ambient-model`, `x-ambient-model-revision`, `x-ambient-diarization-model`
and numeric `Server-Timing` stages when supplied. If a private provider
returns HTTP 503 with `error.code=preempted`, reschedule without counting
a failed attempt. For HTTP 429 with `inference_busy`, respect `Retry-After`
and apply scheduler backoff. Gateway quota errors and generic 503s use
normal error handling. The gateway strips
provider error text.

## Live sessions

Use `?model=multilingual_v2_rnnt`, `?intent=transcription`, or both
parameters. With only intent the registry alias `realtime/default` wins
and is subject to the same grants. Without it there must be exactly one
eligible configured model. A temporary outage does not change the default.
On `realtime_model_required`, supply a model explicitly.

After `session.created`, send a session update with the public model name.

```json
{"type":"session.update","session":{"type":"transcription","audio":{"input":{"format":{"type":"audio/pcm","rate":16000},"turn_detection":null,"transcription":{"model":"multilingual_v2_rnnt"}}}}}
```

Wait for `session.updated`. Send base64 PCM16 in `input_audio_buffer.append`,
then `input_audio_buffer.commit`. Handle `input_audio_buffer.committed`,
`conversation.item.input_audio_transcription.delta`, the corresponding
`.completed` event and `error`. Use 24000 Hz for standard input. For
Audio Inference revisions use 16000 Hz and replace the provisional text
on `audio.transcription.revision`. The provider and model stay pinned.
ZATO translates the public name in session updates. Changing models closes
the connection with 1008. Open a fresh session after disconnection. The
session deadline is one hour with 120 s idle timeout and 1 MiB per event.

## Ambient configuration

Merge this section into the Ambient API product configuration. Use the
public IDs from the published catalog. Put the key in the service environment.
Keep the canonical encoder identity, revision and dimension in the existing
speaker identity configuration.

```toml
[audio_inference]
base_url = "https://zato.example/v1"
token_env = "ZATO_AUDIO_KEY"
asr_model = "multilingual_v2_rnnt"
diarization_model = "studio/turns"
embedding_model = "redimnet2-plus"
```

For direct ambientd clients use a separate credential in
`AMBIENT_INFERENCE_KEY` and configure the client profile independently.

```toml
[asr.inference]
enabled = true
base_url = "https://zato.example/v1"
use_key = true
model = "mt-sidon-gigaam"
diarize = true
realtime_model = "multilingual_v2_rnnt"
revisions = true
```

For plain transcription set `diarize = false` and choose a model with
`json`. Ensure the desktop microphone configuration uses 16000 Hz for
live capture. Without revisions the client sends 24000 Hz.

## Accounting

Set [model pricing](AGENT_API.md#pricing)
separately for each node and operation. The USD rate per minute uses the
measured recording length or Realtime audio sent, excluding idle time.
Speech synthesis uses the number of input characters. A reference price
of 0.006 USD per minute gives a cloud estimate of 0.36 USD for one hour.


In Analytics filter by key, operation, provider, requested model or
resolved model. The same filters work on `POST /admin/v1/analytics`.
`active_realtime` is a current count. Closed sessions and HTTP requests
contribute historical metrics. Each group with audio measurements
includes its own `groups[].metrics` breakdown. Read `metrics` as pairs of sum and sample
count. For `service.audio_seconds`, `service.preemptions` and
`service.realtime_sessions`, `service.realtime_errors` and
`service.realtime_disconnects`, use the sum. For latency use the mean
over measured samples. HTTP `service.rtf` is upstream wall time divided by
audio duration. Live `service.first_partial_ms` and `service.first_final_ms`
start at the first audio append. `service.commit_to_final_ms` starts at
commit. Missing measurements are unknown. Request logs exclude audio,
transcript contents, speaker vectors and WebSocket event bodies.
