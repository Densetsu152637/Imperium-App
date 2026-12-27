import hashlib
import io
import wave

import pytest

from imperium_media.errors import (
    CANCELLED,
    INVALID_PARAMS,
    INVALID_REQUEST,
    JOB_EXISTS,
    NOT_LOADED,
    OUTPUT_FAILED,
    OUTPUT_OUTSIDE,
    PARSE_ERROR,
    UNKNOWN_PIPELINE,
)
from imperium_media.server import Server

SPEECH = "fake-speech"


def job(job_id, output, **params):
    params.setdefault("text", "hello")
    return {"pipeline": SPEECH, "job_id": job_id, "output": output, "params": params}


@pytest.fixture
def loaded(client):
    client.call("pipeline.load", {"pipeline": SPEECH})
    return client


def wait_for_progress(client):
    while not any(n["method"] == "job.progress" for n in client.notifications):
        message = client.read()
        if "method" in message:
            client.notifications.append(message)


def test_hello_and_list(client):
    hello = client.call("system.hello")["result"]
    assert hello["protocol"] == 1
    assert hello["device"] in {"cuda", "rocm", "mps", "cpu"}
    listed = client.call("pipelines.list")["result"]["pipelines"]
    assert [p["id"] for p in listed] == [SPEECH, "kokoro-speech"]
    assert listed[0]["modality"] == "speech"
    assert listed[0]["vram_bytes"] >= 0 and listed[0]["ram_bytes"] > 0 and listed[0]["model"]


def test_speech_job_with_progress(loaded):
    reply = loaded.call("job.run", job("a", "wav/a.wav", seconds=0.25, steps=3))
    result = reply["result"]
    data = (loaded.output_dir / "wav" / "a.wav").read_bytes()
    assert result["mime"] == "audio/wav"
    assert result["bytes"] == len(data)
    assert result["sha256"] == hashlib.sha256(data).hexdigest()
    with wave.open(io.BytesIO(data)) as wav:
        assert wav.getnchannels() == 1 and wav.getframerate() == 16000
        assert wav.getnframes() == 4000
    progress = [n["params"] for n in loaded.notifications if n["method"] == "job.progress"]
    assert [p["job_id"] for p in progress] == ["a"] * 4
    fractions = [p["fraction"] for p in progress]
    assert fractions == sorted(fractions) and fractions[-1] == 1.0
    assert list(loaded.output_dir.rglob("*.part")) == []


def test_speech_job_is_deterministic(loaded):
    hashes = {
        loaded.call("job.run", job(f"d{n}", f"d{n}.wav", seed=9))["result"]["sha256"]
        for n in range(2)
    }
    assert len(hashes) == 1


def test_cancel_slow_job_and_id_is_free_at_once(loaded):
    run = loaded.send("job.run", job("slow", "slow.wav", steps=200, step_delay_ms=100))
    wait_for_progress(loaded)
    assert loaded.call("job.cancel", {"job_id": "slow"})["result"] == {"cancelled": True}
    assert loaded.reply(run)["error"]["code"] == CANCELLED
    assert not (loaded.output_dir / "slow.wav").exists()
    # The id was released before the response went out: no race for either of these.
    assert loaded.call("job.cancel", {"job_id": "slow"})["result"] == {"cancelled": False}
    assert "result" in loaded.call("job.run", job("slow", "again.wav"))


def test_running_job_id_is_refused(loaded):
    run = loaded.send("job.run", job("busy", "busy.wav", steps=200, step_delay_ms=100))
    wait_for_progress(loaded)
    assert loaded.call("job.run", job("busy", "other.wav"))["error"]["code"] == JOB_EXISTS
    loaded.call("job.cancel", {"job_id": "busy"})
    assert loaded.reply(run)["error"]["code"] == CANCELLED


def test_two_jobs_on_one_output(loaded):
    first = loaded.send("job.run", job("one", "same.wav", steps=5, step_delay_ms=50, text="a"))
    second = loaded.send("job.run", job("two", "same.wav", steps=5, step_delay_ms=50, text="b"))
    results = [loaded.reply(first), loaded.reply(second)]
    # Windows may refuse one rename while the other holds the target; that is -32011, never a mix.
    assert all("result" in r or r["error"]["code"] == OUTPUT_FAILED for r in results)
    won = {r["result"]["sha256"] for r in results if "result" in r}
    assert won
    data = (loaded.output_dir / "same.wav").read_bytes()
    assert hashlib.sha256(data).hexdigest() in won
    assert [p.name for p in loaded.output_dir.iterdir()] == ["same.wav"]


def test_eof_cancels_running_jobs(loaded):
    loaded.send("job.run", job("eof", "eof.wav", steps=500, step_delay_ms=100))
    wait_for_progress(loaded)
    loaded.close()
    assert loaded.proc.returncode == 0
    assert list(loaded.output_dir.iterdir()) == []


@pytest.mark.parametrize(
    "target",
    [
        "../escape.wav",
        "a/../../escape.wav",
        "a//b.wav",
        ".",
        "/etc/x.wav",
        "C:/x.wav",
        "C:foo.wav",
        "\\\\host\\share\\x.wav",
        "a\\b.wav",
        "a.wav:ads",
        "a\x00b.wav",
        "CON",
        "con.wav",
        "sub/NUL.txt",
        "Aux.tar.gz",
        "com1.wav",
        "LPT9",
    ],
)
def test_bad_output_is_refused_before_any_work(loaded, tmp_path, target):
    reply = loaded.call("job.run", job("x", target, steps=1000, step_delay_ms=1000))
    assert reply["error"]["code"] == OUTPUT_OUTSIDE
    assert not [n for n in loaded.notifications if n["method"] == "job.progress"]
    assert not (tmp_path / "escape.wav").exists()
    assert list(loaded.output_dir.iterdir()) == []


def test_reserved_lookalikes_are_allowed(loaded):
    for name in ("console.wav", "com10.wav", "nul_x.wav"):
        assert "result" in loaded.call("job.run", job("ok", name))


def test_output_through_directory_symlink_is_rejected(loaded, tmp_path):
    outside = tmp_path / "elsewhere"
    outside.mkdir()
    try:
        (loaded.output_dir / "link").symlink_to(outside, target_is_directory=True)
    except OSError:
        pytest.skip("no privilege to create symlinks on this machine")
    assert loaded.call("job.run", job("x", "link/a.wav"))["error"]["code"] == OUTPUT_OUTSIDE
    assert list(outside.iterdir()) == []


def test_output_through_file_symlinks_is_rejected(loaded, tmp_path):
    victim = tmp_path / "victim.wav"
    victim.write_bytes(b"keep")
    try:
        (loaded.output_dir / "file.wav").symlink_to(victim)
        (loaded.output_dir / "dangling.wav").symlink_to(tmp_path / "nowhere.wav")
    except OSError:
        pytest.skip("no privilege to create symlinks on this machine")
    for name in ("file.wav", "dangling.wav"):
        assert loaded.call("job.run", job("x", name))["error"]["code"] == OUTPUT_OUTSIDE
    assert victim.read_bytes() == b"keep"
    assert not (tmp_path / "nowhere.wav").exists()


def test_planted_part_symlink_is_never_followed(tmp_path, monkeypatch):
    out = tmp_path / "out"
    out.mkdir()
    victim = tmp_path / "victim.bin"
    victim.write_bytes(b"keep")
    monkeypatch.setattr("imperium_media.server.secrets.token_hex", lambda _n: "fixed")
    try:
        (out / ".j.fixed.part").symlink_to(victim)
    except OSError:
        pytest.skip("no privilege to create symlinks on this machine")
    server = Server(io.BytesIO(), io.BytesIO(), str(out))
    with pytest.raises(Exception) as caught:
        server._write(out / "a.wav", b"new", "j")
    assert getattr(caught.value, "code", None) is not None
    assert victim.read_bytes() == b"keep"
    assert not (out / "a.wav").exists()


def test_unknown_and_unloaded_pipeline(client):
    assert client.call("job.run", job("u", "u.wav"))["error"]["code"] == NOT_LOADED
    bad = job("u", "u.wav")
    bad["pipeline"] = "nope"
    assert client.call("job.run", bad)["error"]["code"] == UNKNOWN_PIPELINE
    client.call("pipeline.load", {"pipeline": SPEECH})
    client.call("pipeline.unload", {"pipeline": SPEECH})
    assert client.call("job.run", job("u", "u.wav"))["error"]["code"] == NOT_LOADED


def test_survives_malformed_lines(client):
    for bad in (b"{not json\n", b"\xff\xfe\n", b"[1,2]\n", b'{"jsonrpc":"2.0"}\n'):
        client.send_raw(bad)
    codes = [client.read()["error"]["code"] for _ in range(4)]
    assert codes == [PARSE_ERROR, PARSE_ERROR, INVALID_REQUEST, INVALID_REQUEST]
    assert client.call("system.hello")["result"]["protocol"] == 1


def test_survives_oversized_line(client):
    client.send_raw(b"x" * (2 * 1024 * 1024) + b"\n")
    assert client.read()["error"]["code"] == PARSE_ERROR
    assert client.call("pipelines.list")["result"]["pipelines"]


def test_survives_hostile_json(loaded):
    loaded.send_raw(b"[" * 500_000 + b"\n")
    assert loaded.read()["error"]["code"] == PARSE_ERROR
    loaded.send_raw(b'{"jsonrpc":"2.0","id":1,"method":"x","params":{"n":' + b"9" * 5000 + b"}}\n")
    assert loaded.read()["error"]["code"] in {PARSE_ERROR, -32601}
    nan = job("n", "n.wav")
    nan["params"]["seconds"] = float("nan")
    assert loaded.call("job.run", nan)["error"]["code"] == INVALID_PARAMS
    lone = job("s", "s.wav", text="\ud800")
    assert loaded.call("job.run", lone)["error"]["code"] == INVALID_PARAMS
    assert loaded.call("system.hello")["result"]["protocol"] == 1


def test_unknown_method_and_bad_params(loaded):
    assert loaded.call("nope")["error"]["code"] == -32601
    assert loaded.call("pipeline.load", {"pipeline": 5})["error"]["code"] == -32602
    assert loaded.call("job.run", job("b", "b.wav", seconds=0))["error"]["code"] == -32602


def test_stdout_carries_only_protocol(client):
    client.call("system.hello")
    client.close()
    assert client.proc.returncode == 0
    assert client.lines.get(timeout=5) is None
