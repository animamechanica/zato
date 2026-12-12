"""One offline MusicGen inference. Read JSON on stdin, write mono PCM WAV."""
import io
import json
import math
import os
from pathlib import Path
import resource
import sys
import threading
import time
import wave


def memory_limit():
    # Darwin reports bytes. Linux is monitored by the job owner via /proc.
    while True:
        if resource.getrusage(resource.RUSAGE_SELF).ru_maxrss > 8 << 30:
            os._exit(1)
        time.sleep(0.25)


def generate(weights, prompt, duration):
    os.environ.update(HF_HUB_OFFLINE="1", HF_HUB_DISABLE_TELEMETRY="1",
                      TOKENIZERS_PARALLELISM="false", OMP_NUM_THREADS="4")
    import torch
    from transformers import AutoProcessor, MusicgenForConditionalGeneration

    torch.set_num_threads(4)
    processor = AutoProcessor.from_pretrained(weights, local_files_only=True)
    model = MusicgenForConditionalGeneration.from_pretrained(
        weights, local_files_only=True, use_safetensors=True).eval()
    rate = model.config.audio_encoder.sampling_rate
    inputs = processor(text=[prompt], padding=True, return_tensors="pt")
    if inputs.input_ids.shape[1] > 512:
        raise ValueError("prompt too long")
    # 50 EnCodec frames per second plus the delay between four codebooks.
    frames = math.ceil(duration * 50) + model.config.decoder.num_codebooks - 1
    with torch.inference_mode():
        audio = model.generate(**inputs, do_sample=True, max_new_tokens=frames)
    samples = audio[0, 0, :round(duration * rate)]
    if not samples.isfinite().all() or samples.abs().max() == 0:
        raise ValueError("invalid audio")
    out = io.BytesIO()
    with wave.open(out, "wb") as wav:
        wav.setparams((1, 2, rate, 0, "NONE", "not compressed"))
        wav.writeframes((samples.clamp(-1, 1) * 32767).round().numpy().astype("<i2").tobytes())
    return out.getvalue()


if __name__ == "__main__":
    if sys.platform == "darwin":
        threading.Thread(target=memory_limit, daemon=True).start()
    request = json.load(sys.stdin)
    sys.stdout.buffer.write(generate(Path(sys.argv[1]), request["prompt"], request["duration"]))
