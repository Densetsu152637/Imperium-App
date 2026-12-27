"""The pipeline registry: `fake` (standard library only, for tests) and `kokoro-speech`."""

import threading

from imperium_media.pipelines.fake import Cancelled, FakePipelines
from imperium_media.pipelines.kokoro import KokoroPipelines


class Pipelines:
    def __init__(self, device: str):
        self._fake = FakePipelines()
        # Speech runs on the CPU: the GPU is left to the language models.
        del device
        self._kokoro = KokoroPipelines("cpu")

    def _owner(self, name: str):
        return self._kokoro if name == "kokoro-speech" else self._fake

    def list(self) -> list[dict]:
        return self._fake.list() + self._kokoro.list()

    def load(self, name: str) -> None:
        if name == "kokoro-speech":
            self._kokoro.load(name)

    def unload(self, name: str) -> None:
        if name == "kokoro-speech":
            self._kokoro.unload(name)

    def run(self, name: str, params: dict, cancel: threading.Event, progress, log) -> tuple:
        """Return `(bytes, mime)`. `progress(fraction, stage)`, `log(level, message)`."""
        if name == "kokoro-speech":
            return self._kokoro.run(name, params, cancel, progress, log)
        return self._owner(name).run(name, params, cancel, progress)


__all__ = ["Cancelled", "Pipelines"]
