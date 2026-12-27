---
section: Added
---
- Phone app: pairing by QR code now uses Noise keys (`imperium phone pair --qr`, the app's new scan
  button), so no token is stored or sent and replies up to 16 MiB arrive whole. Revoking a phone
  removes its key. Phones paired before keep working. (PT/3)
