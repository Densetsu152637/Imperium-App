---
section: Fixed
---

- Server: the llama.cpp and vLLM compose overrides start the daemon. Their endpoints are now named `llama_server` and `vllm_server`, since `llamacpp` and `vllm` are reserved for models the daemon runs itself.
- A configuration with `media.image.backend = "sidecar"` starts again: the image table is ignored with a warning.
- `imperium config explain` answers when the settings are invalid.
