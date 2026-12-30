---
section: Fixed
---
- The pre-push format check no longer reads the cargo configuration of the commit being pushed, so pushing a commit that was never checked out cannot run its code.
