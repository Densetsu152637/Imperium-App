---
section: Added
---

- Phone: an Agents tab lists the persistent agents with status, reason, warning and open suggestions. Pause and Dismiss need the `approve` scope. Resume and starting a suggestion need the new `resume` scope, given on the computer when the phone is paired (`imperium phone pair --qr --scopes read,approve,resume`; a typed code cannot grant it). Phones paired before keep their scopes. With the app lock on these four actions ask for it.
