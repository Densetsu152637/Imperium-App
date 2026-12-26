---
section: Fixed
---

- A turn at medium effort, the default, works on local models whose chat template does not know that
  level, such as Qwen4, which refused it with HTTP 500: it is sent as the nearest level the template
  names, and the effort selector shows which, such as *Medium effort (sent as high)* (#885).
