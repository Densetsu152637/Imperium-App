"""The JSON-RPC loop: reads requests, runs jobs on threads so `job.cancel` can arrive mid-job."""

import hashlib
import importlib.util
import os
import re
import secrets
import threading
from pathlib import Path

from imperium_media import PROTOCOL_VERSION, SIDECAR_VERSION
from imperium_media.errors import (
    CANCELLED,
    INTERNAL_ERROR,
    INVALID_PARAMS,
    INVALID_REQUEST,
    JOB_EXISTS,
    METHOD_NOT_FOUND,
    NOT_LOADED,
    OUTPUT_FAILED,
    OUTPUT_OUTSIDE,
    PARSE_ERROR,
    UNKNOWN_PIPELINE,
    RpcError,
)
from imperium_media.framing import FrameError, Writer, read_message
from imperium_media.pipelines import Cancelled, Pipelines


def detect_device() -> str:
    """`cuda`, `rocm`, `mps` or `cpu`. Without PyTorch installed (the default) it is `cpu`."""
    if importlib.util.find_spec("torch") is None:
        return "cpu"
    import torch  # noqa: PLC0415 - only when the extra is installed

    if torch.cuda.is_available():
        return "rocm" if getattr(torch.version, "hip", None) else "cuda"
    mps = getattr(torch.backends, "mps", None)
    if mps is not None and mps.is_available():
        return "mps"
    return "cpu"


# CON, PRN, AUX, NUL, COM1-9, LPT1-9, with or without an extension, in any case.
_RESERVED = re.compile(r"^(con|prn|aux|nul|com[1-9]|lpt[1-9])(\..*)?$", re.IGNORECASE)


def _error_message(request_id, code: int, message: str) -> dict:
    return {"jsonrpc": "2.0", "id": request_id, "error": {"code": code, "message": message}}


def _string(params: dict, key: str) -> str:
    value = params.get(key)
    if not isinstance(value, str) or not value:
        raise RpcError(INVALID_PARAMS, f"{key} must be a non-empty string")
    return value


class Server:
    def __init__(self, stdin, stdout, output_dir: str):
        self._in = stdin
        self._out = Writer(stdout)
        self._root = Path(os.path.realpath(output_dir))
        self._pipelines = Pipelines(detect_device())
        self._declared = {p["id"]: p for p in self._pipelines.list()}
        self._loaded: set[str] = set()
        self._jobs: dict[str, threading.Event] = {}
        self._lock = threading.Lock()
        self._threads: list[threading.Thread] = []

    # -- loop -------------------------------------------------------------------------------

    def serve(self) -> None:
        while True:
            try:
                message = read_message(self._in)
            except FrameError as exc:
                self._error(None, PARSE_ERROR, str(exc))
                continue
            if message is None:
                break
            self._handle(message)
        with self._lock:
            for event in self._jobs.values():
                event.set()
        for thread in self._threads:
            thread.join()

    def _handle(self, message) -> None:
        if (
            not isinstance(message, dict)
            or message.get("jsonrpc") != "2.0"
            or not isinstance(message.get("method"), str)
        ):
            self._error(None, INVALID_REQUEST, "not a JSON-RPC 2.0 request object")
            return
        request_id = message.get("id")
        notification = "id" not in message
        if not notification and (
            isinstance(request_id, bool) or not isinstance(request_id, int | str)
        ):
            self._error(None, INVALID_REQUEST, "id must be a string or an integer")
            return
        params = message.get("params", {})
        if not isinstance(params, dict):
            if not notification:
                self._error(request_id, INVALID_PARAMS, "params must be an object")
            return
        method = message["method"]
        try:
            if method == "job.run":
                self._start_job(request_id, params, notification)
                return
            result = self._dispatch(method, params)
        except RpcError as exc:
            if not notification:
                self._error(request_id, exc.code, exc.message)
            return
        except Exception as exc:  # noqa: BLE001 - a bug in a method must not end the loop
            if not notification:
                self._error(request_id, INTERNAL_ERROR, f"internal error: {type(exc).__name__}")
            return
        if not notification:
            self._out.send({"jsonrpc": "2.0", "id": request_id, "result": result})

    def _dispatch(self, method: str, params: dict) -> dict:
        if method == "system.hello":
            return {
                "protocol": PROTOCOL_VERSION,
                "sidecar": SIDECAR_VERSION,
                "device": detect_device(),
            }
        if method == "pipelines.list":
            return {"pipelines": self._pipelines.list()}
        if method == "pipeline.load":
            name = self._known(params)
            self._pipelines.load(name)
            with self._lock:
                self._loaded.add(name)
            return {"loaded": True}
        if method == "pipeline.unload":
            name = self._known(params)
            with self._lock:
                self._loaded.discard(name)
            self._pipelines.unload(name)
            return {"loaded": False}
        if method == "job.cancel":
            job_id = _string(params, "job_id")
            with self._lock:
                event = self._jobs.get(job_id)
            if event is not None:
                event.set()
            return {"cancelled": event is not None}
        raise RpcError(METHOD_NOT_FOUND, f"unknown method {method}")

    def _known(self, params: dict) -> str:
        name = _string(params, "pipeline")
        if name not in self._declared:
            raise RpcError(UNKNOWN_PIPELINE, f"unknown pipeline {name}")
        return name

    # -- jobs -------------------------------------------------------------------------------

    def _start_job(self, request_id, params: dict, notification: bool) -> None:
        if notification:
            return
        try:
            name = self._known(params)
            job_id = _string(params, "job_id")
            target = self._output_path(_string(params, "output"))
            with self._lock:
                if name not in self._loaded:
                    raise RpcError(NOT_LOADED, f"pipeline {name} is not loaded")
                if job_id in self._jobs:
                    raise RpcError(JOB_EXISTS, f"job {job_id} is already running")
                cancel = threading.Event()
                self._jobs[job_id] = cancel
        except RpcError as exc:
            self._error(request_id, exc.code, exc.message)
            return
        job_params = params.get("params", {})
        thread = threading.Thread(
            target=self._run_job,
            args=(request_id, name, job_id, job_params, target, cancel),
            daemon=True,
        )
        self._threads.append(thread)
        thread.start()

    def _run_job(self, request_id, name, job_id, job_params, target: Path, cancel) -> None:
        def progress(fraction: float, stage: str) -> None:
            self._out.send(
                {
                    "jsonrpc": "2.0",
                    "method": "job.progress",
                    "params": {"job_id": job_id, "fraction": fraction, "stage": stage},
                }
            )

        def log(level: str, message: str) -> None:
            self._out.send(
                {
                    "jsonrpc": "2.0",
                    "method": "job.log",
                    "params": {"job_id": job_id, "level": level, "message": message},
                }
            )

        try:
            if not isinstance(job_params, dict):
                raise RpcError(INVALID_PARAMS, "params must be an object")
            data, mime = self._pipelines.run(name, job_params, cancel, progress, log)
            self._write(target, data, job_id)
            response = {
                "jsonrpc": "2.0",
                "id": request_id,
                "result": {
                    "output": str(target),
                    "mime": mime,
                    "bytes": len(data),
                    "sha256": hashlib.sha256(data).hexdigest(),
                },
            }
        except Cancelled:
            response = _error_message(request_id, CANCELLED, "the job was cancelled")
        except RpcError as exc:
            response = _error_message(request_id, exc.code, exc.message)
        except Exception as exc:  # noqa: BLE001 - report, keep serving
            response = _error_message(
                request_id, INTERNAL_ERROR, f"internal error: {type(exc).__name__}"
            )
        # The id is free again before the caller can see the response, so reuse never races.
        with self._lock:
            self._jobs.pop(job_id, None)
        self._out.send(response)

    def _output_path(self, requested: str) -> Path:
        """Resolve `requested` against the output folder; it must stay inside after symlinks.

        Absolute paths, NUL, `:`, backslashes, `..` parts and Windows reserved device names are
        refused up front, on every platform, so a job never runs for an output it cannot write.
        """
        parts = requested.split("/")
        if (
            not requested
            or chr(0) in requested
            or ":" in requested
            or "\\" in requested
            or requested.startswith("/")
            or any(not part or part in (".", "..") for part in parts)
            or any(_RESERVED.match(part) for part in parts)
        ):
            raise RpcError(OUTPUT_OUTSIDE, "output must be a plain relative path inside the folder")
        try:
            path = Path(os.path.realpath(self._root / requested))
        except (ValueError, OSError):
            raise RpcError(OUTPUT_OUTSIDE, "output is not a usable path") from None
        if path == self._root or not path.is_relative_to(self._root):
            raise RpcError(OUTPUT_OUTSIDE, "output must name a file inside the output folder")
        return path

    def _write(self, target: Path, data: bytes, job_id: str) -> None:
        """Write via a private temp file (unique name, created exclusively), then rename."""
        label = re.sub(r"[^A-Za-z0-9]", "_", job_id)[:32]
        temp = target.with_name(f".{label}.{secrets.token_hex(8)}.part")
        flags = os.O_WRONLY | os.O_CREAT | os.O_EXCL
        flags |= getattr(os, "O_BINARY", 0) | getattr(os, "O_NOFOLLOW", 0)
        try:
            target.parent.mkdir(parents=True, exist_ok=True)
            fd = os.open(temp, flags, 0o600)
            with os.fdopen(fd, "wb") as out:
                out.write(data)
            os.replace(temp, target)
        except OSError as exc:
            temp.unlink(missing_ok=True)
            raise RpcError(OUTPUT_FAILED, f"could not write the output: {exc.strerror}") from None

    def _error(self, request_id, code: int, message: str) -> None:
        self._out.send(_error_message(request_id, code, message))
