---
section: Fixed
---
- Groundwork, not yet used by the app: a Ratio run that goes on at another pool worker no longer fails on a tool call that was open when the first worker was lost; the call is answered as failed, is not run again, and the run continues.
