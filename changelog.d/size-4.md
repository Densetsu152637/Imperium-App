---
section: Changed
---
- SIZE-4 The protocol crate writes its method markers and wire types through macro_rules in one file, with no change to the wire or the exported types. By scripts/ci/loc-report.mjs its src lines go from 17,970 to 16,243 (all Rust from 24,720 to 23,044).
