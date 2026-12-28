"""The real Kokoro-82M, with the network blocked. Needs `--extra torch-cpu` and the downloaded
files in `$IMPERIUM_MEDIA_MODELS`; the `python-media-models` CI job provides both."""

import io
import os
import socket
import threading
import wave

import pytest

from imperium_media.pipelines import kokoro

pytestmark = pytest.mark.skipif(
    not os.environ.get(kokoro.MODELS_ENV), reason="needs the downloaded Kokoro files"
)


@pytest.fixture(autouse=True)
def no_network(monkeypatch):
    def blocked(*_args, **_kwargs):
        raise OSError("the network is blocked in this test")

    monkeypatch.setenv("HF_HUB_OFFLINE", "1")
    monkeypatch.setattr(socket.socket, "connect", blocked)
    monkeypatch.setattr(socket, "getaddrinfo", blocked)


@pytest.mark.parametrize("voice", ["af_heart", "bm_george"])
def test_speech_is_a_non_empty_wav_of_the_requested_voice(voice):
    pipelines = kokoro.KokoroPipelines("cpu")
    pipelines.load(kokoro.NAME)
    log = []
    data, mime = pipelines.run(
        kokoro.NAME,
        {"text": "Hello from Imperium.", "voice": voice},
        threading.Event(),
        lambda *_: None,
        lambda _level, message: log.append(message),
    )
    assert mime == "audio/wav"
    assert any(voice in message for message in log)
    with wave.open(io.BytesIO(data)) as wav:
        assert wav.getframerate() == kokoro.SAMPLE_RATE
        assert wav.getnframes() > kokoro.SAMPLE_RATE // 4
