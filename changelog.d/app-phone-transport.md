---
section: Changed
---

- The phone app pairs only by Noise keys, from the link of `imperium phone pair --qr`; older
  links and typed codes are refused. The numeric code pairs the browser page only, and `POST
  /pair` needs the page's `Origin`. Phones paired before keep working until revoked.
