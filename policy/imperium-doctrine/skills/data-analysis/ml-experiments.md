# ML experiments

Role: shared. Lane: core. Load when: training, fine-tuning or evaluating a machine-learning model.

The [data analysis workflow](SKILL.md) applies; this file adds the rules for training runs.

- Freeze the held-out evaluation split before the first run, record its revision or hash, and never tune on it. Use a separate validation split for model selection.
- Keep a per-run ledger: run ID, code revision, data revision, configuration and seed, hardware, duration, metrics and checkpoint path.
- Compare against a baseline (the current model or a simple reference) and report the variance across seeds or repeated runs; a difference within that variance is not an improvement.
- Before a long run, check that the model, batch and optimizer state fit the available memory with a short trial, and estimate duration.
- Save checkpoints at intervals and make the run resumable from the latest one; record the resume point in the ledger when a run is interrupted.
- Training and large evaluation runs occupy shared hardware: run them under [shared hardware tests](../ci-and-hardware/SKILL.md#shared-hardware-tests).
