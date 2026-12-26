---
section: Fixed
---

- The shared RPC test fixture uses a separate in-memory secret store for each connection,
  so session startup and cleanup in those tests no longer depend on the host keychain.
