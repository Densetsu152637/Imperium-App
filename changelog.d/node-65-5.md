---
section: Added
---

- Headless evaluations can use code mode: `--flag code_mode=on` (off by default; `auto` turns it on for a local model) offers the agent `run_script`, with `script_calls`, `script_exec_secs` and `script_output_chars` to set its budgets, and the result lists each program that ran.
- The first `run_script` program after the daemon starts on Windows now waits for its folders to be labelled instead of failing.
