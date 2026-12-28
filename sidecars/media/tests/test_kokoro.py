"""`kokoro-speech` without PyTorch: what is refused before anything loads."""

import threading

import pytest

from imperium_media.errors import INTERNAL_ERROR, INVALID_PARAMS, RpcError
from imperium_media.pipelines import Pipelines, kokoro


def refused(params: dict) -> RpcError:
    with pytest.raises(RpcError) as caught:
        kokoro.Kokoro("cpu").synthesize(params, threading.Event(), print, print)
    return caught.value


@pytest.mark.parametrize(
    "voice",
    ["nobody", "jf_alpha", "../af_heart", "af_heart.pt", "/tmp/evil.pt", "C:\\evil.pt", "", 1],  # noqa: S108
)
def test_an_unknown_voice_or_a_path_is_refused(voice):
    assert refused({"text": "hello", "voice": voice}).code == INVALID_PARAMS


def test_only_english_voices_and_the_default_is_one():
    assert {voice[0] for voice in kokoro.VOICES} == {"a", "b"}
    assert kokoro.DEFAULT_VOICE in kokoro.VOICES
    assert len(kokoro.VOICES) == 28


def test_text_and_speed_are_checked():
    assert refused({"text": " "}).code == INVALID_PARAMS
    assert refused({"text": "a", "speed": 9}).code == INVALID_PARAMS


def test_without_setup_it_says_so(monkeypatch):
    monkeypatch.delenv(kokoro.MODELS_ENV, raising=False)
    error = refused({"text": "hello"})
    assert error.code == INTERNAL_ERROR and "media setup" in error.message


def test_the_sidecar_claims_no_video_memory_for_speech_on_a_gpu_machine():
    # Speech runs on the CPU, so a GPU the language models filled must not refuse it.
    listed = {pipeline["id"]: pipeline for pipeline in Pipelines("cuda").list()}
    assert listed[kokoro.NAME]["vram_bytes"] == 0
    assert listed[kokoro.NAME]["ram_bytes"] > 0
