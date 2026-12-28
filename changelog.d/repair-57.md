---
section: Fixed
---

- Windows: confined math and lookup servers start again. Their launcher no longer needs `LOCALAPPDATA`, which its cleared environment does not hold, to find the lock it takes while opening its sandbox profile.
