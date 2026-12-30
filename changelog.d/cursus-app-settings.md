---
section: Changed
---
- The runtime for Princeps weight files is now Cursus: its settings are `runtime.cursus.*` and its models are `cursus:<id>`. The first start moves the earlier runtime settings and model names in your `config.toml`, keeping comments; if the file cannot be rewritten they are still read. Agents are refused these settings under either name.
