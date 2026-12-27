"""`kokoro-speech`: Kokoro-82M, English only, run from files that setup downloaded.

The voice comes from a language model, so it is untrusted: it must be one of [`VOICES`]. The
`kokoro` package would load any value ending in `.pt` from that path, so it is never handed the
string: this module loads the voice tensor from its own file and passes the tensor.
Nothing here reaches the network, and the heavy imports happen only when the pipeline loads.
"""

import io
import os
import threading
import wave
from pathlib import Path

from imperium_media.errors import INTERNAL_ERROR, INVALID_PARAMS, RpcError
from imperium_media.pipelines.fake import Cancelled

NAME = "kokoro-speech"
REPO = "hexgrad/Kokoro-82M"
REVISION = "f3ff3571791e39611d31c381e3a41a3af07b4987"
WEIGHTS = "kokoro-v1_0.pth"
DEFAULT_VOICE = "af_heart"
# Every English voice of the pinned revision: `a` is American, `b` British.
VOICES = tuple(
    "af_alloy af_aoede af_bella af_heart af_jessica af_kore af_nicole af_nova af_river af_sarah "
    "af_sky am_adam am_echo am_eric am_fenrir am_liam am_michael am_onyx am_puck am_santa "
    "bf_alice bf_emma bf_isabella bf_lily bm_daniel bm_fable bm_george bm_lewis".split()
)
FILES = ("config.json", WEIGHTS, *(f"voices/{voice}.pt" for voice in VOICES))
SAMPLE_RATE = 24000
MAX_TEXT = 10_000
# What loading claims, measured roughly: the 82M weights plus PyTorch and the English G2P.
RAM_BYTES = 2 << 30
VRAM_BYTES = 1 << 30
MODELS_ENV = "IMPERIUM_MEDIA_MODELS"


def models_dir() -> Path:
    value = os.environ.get(MODELS_ENV)
    if not value:
        raise RpcError(INTERNAL_ERROR, "kokoro-speech is not set up: run `imperium media setup`")
    return Path(value)


def check_params(params: dict) -> tuple[str, str, float]:
    """`(text, voice, speed)`, refused before anything is imported or loaded."""
    text = params.get("text")
    if not isinstance(text, str) or not text.strip() or len(text) > MAX_TEXT:
        raise RpcError(INVALID_PARAMS, f"text must be a non-empty string of at most {MAX_TEXT}")
    try:
        text.encode("utf-8")
    except UnicodeEncodeError:
        raise RpcError(INVALID_PARAMS, "text must be valid Unicode") from None
    voice = params.get("voice", DEFAULT_VOICE)
    if not isinstance(voice, str) or voice not in VOICES:
        raise RpcError(INVALID_PARAMS, f"unknown voice; use one of: {', '.join(VOICES)}")
    speed = params.get("speed", 1.0)
    if isinstance(speed, bool) or not isinstance(speed, int | float) or not 0.5 <= speed <= 2:
        raise RpcError(INVALID_PARAMS, "speed must be a number in 0.5..2")
    return text, voice, float(speed)


def to_wav(chunks: list) -> bytes:
    """Mono 16-bit WAV from float sample arrays in -1..1."""
    import numpy as np  # noqa: PLC0415 - only with the torch extra

    samples = np.clip(np.concatenate(chunks), -1.0, 1.0)
    buffer = io.BytesIO()
    with wave.open(buffer, "wb") as out:
        out.setnchannels(1)
        out.setsampwidth(2)
        out.setframerate(SAMPLE_RATE)
        out.writeframes((samples * 32767).astype("<i2").tobytes())
    return buffer.getvalue()


class Kokoro:
    """The loaded model and one G2P pipeline per English accent."""

    def __init__(self, device: str):
        # ROCm builds of PyTorch call their device `cuda`; MPS lacks some operators.
        self._device = "cuda" if device in ("cuda", "rocm") else "cpu"
        self._model = None
        self._pipelines: dict = {}
        self._lock = threading.Lock()

    def load(self) -> None:
        with self._lock:
            if self._model is not None:
                return
            root = models_dir()
            if not all((root / name).is_file() for name in FILES):
                raise RpcError(
                    INTERNAL_ERROR, "kokoro-speech is not set up: run `imperium media setup`"
                )
            try:
                from kokoro import KModel  # noqa: PLC0415
            except ImportError:
                raise RpcError(
                    INTERNAL_ERROR, "kokoro is not installed: run `imperium media setup`"
                ) from None
            # Local paths only; `KModel` reads the weights with `torch.load(weights_only=True)`.
            config, weights = str(root / "config.json"), str(root / WEIGHTS)
            model = KModel(repo_id=REPO, config=config, model=weights)
            self._model = model.to(self._device).eval()

    def unload(self) -> None:
        with self._lock:
            self._model = None
            self._pipelines.clear()

    def synthesize(self, params: dict, cancel: threading.Event, progress, log) -> bytes:
        text, voice, speed = check_params(params)
        self.load()
        import torch  # noqa: PLC0415
        from kokoro import KPipeline  # noqa: PLC0415

        with self._lock:
            accent = voice[0]
            pipeline = self._pipelines.get(accent)
            if pipeline is None:
                pipeline = KPipeline(lang_code=accent, repo_id=REPO, model=self._model)
                self._pipelines[accent] = pipeline
            tensor = torch.load(
                models_dir() / "voices" / f"{voice}.pt", map_location="cpu", weights_only=True
            )
            log("info", f"synthesizing {len(text)} characters with {voice}")
            chunks = []
            fraction = 0.0
            for result in pipeline(text, voice=tensor, speed=speed):
                if cancel.is_set():
                    raise Cancelled
                if result.audio is not None:
                    chunks.append(result.audio.cpu().numpy())
                # The number of chunks is not known ahead: approach, never reach, the end.
                fraction += (0.9 - fraction) / 4
                progress(fraction, "synthesize")
        if cancel.is_set():
            raise Cancelled
        if not chunks:
            raise RpcError(INVALID_PARAMS, "the text has nothing that can be spoken in English")
        progress(1.0, "encode")
        return to_wav(chunks)


class KokoroPipelines:
    def __init__(self, device: str):
        self._device = device
        self._model = Kokoro(device)

    def list(self) -> list[dict]:
        gpu = self._device in ("cuda", "rocm")
        return [
            {
                "id": NAME,
                "modality": "speech",
                "model": REPO,
                "vram_bytes": VRAM_BYTES if gpu else 0,
                "ram_bytes": RAM_BYTES,
            }
        ]

    def load(self, _name: str) -> None:
        self._model.load()

    def unload(self, _name: str) -> None:
        self._model.unload()

    def run(self, _name: str, params: dict, cancel: threading.Event, progress, log) -> tuple:
        return self._model.synthesize(params, cancel, progress, log), "audio/wav"
