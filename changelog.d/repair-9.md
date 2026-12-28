---
section: Fixed
---

- A headless evaluation run now sends a harness's request settings to the endpoint as a session does, so
  the second and third askings of a `sample_methods` method are warmer instead of all three taking the
  endpoint's default sampling.
