---
section: Fixed
---

- Language servers stopped for being idle or over the server limit stay stopped until one of their files is used, and large pnpm projects are no longer re-read on every request.
- A plugin from a team's shared list without hooks or servers now waits for your approval like the rest of the list.
- A newly paired computer in the pool reports without a restart, and worker mode comes back when its old port is taken.
- Choosing another verifier variant, or granting a knob range again, works as before.
- A remote session no longer stops language servers of local projects under a folder of the same path.
